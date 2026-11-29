//! The GPU path (see docs/rendering/renderer.md): draws a scene with SDL_Renderer's textured triangles in the
//! place of the CPU rasterizer, on any render driver with no shader of ours.
//! A frame with something the path cannot draw goes to the CPU whole.
//! Programs still read the CPU's pages, and nothing is read back.
//!
//! SmileBASIC 4's sums do not need a shader. A texel times a vertex's color
//! gives `t*c` and `a*ca`, and fixed-function blending then rounds
//! `t*c*a + d*(1-a)` once, the same as the CPU's paints do:
//!
//! - an element over the frame or a layer: `SDL_BLENDMODE_BLEND`;
//! - an additive one: `SDL_BLENDMODE_ADD`, which keeps the destination's alpha;
//! - a layer, its premultiplied texels times the color `c*ca`, `ca`: in modes
//!   1 to 3 the premultiplied blend, the premultiplied add, `SDL_BLENDMODE_MUL`,
//!   and in mode 4 a custom blend of `1-dst, 1`.
//!
//! `SB_GPU` says how it runs:
//!
//! - unset: as the setting says, Auto or CPU;
//! - `0`: the CPU, regardless of the setting;
//! - `1`: draws what it can;
//! - `sync`: the same, and waits for the GPU after each frame to time its work;
//! - `check` or `check:N`: the CPU also draws every Nth frame that the path
//!   draws (every frame by default), the two are compared, and the differences
//!   are printed at the end. `SB_GPU_DUMP=PATH` saves the frame that differed
//!   most as `PATH-gpu.pam` and `PATH-cpu.pam`.
//!
//! `SB_GPU_TOL=PIXELS` sets how far off a texel may be inside a cell of a 4x4
//! layer's grid, to measure it.
//!
//! At start-up the path and the CPU each draw one small scene (see
//! [`crate::render::gpu_golden`]). If the two differ too much, the path stays off.
//! `SB_GPU_TEST=off` skips that, and `SB_GPU_TEST=fail` acts as if it failed.
//! `SB_GPU_GOLDEN=1` runs all the scenes there instead of the emulator, prints the
//! result of each and exits, with status 1 if any differed too much.
//!
//! `SB_GPU_ALONE=1` draws on a separate renderer with no window, through
//! SDL's GPU driver, to measure or check that driver without a display. The
//! window then shows none of it.
//!
//! Mosaic and blur do not need a shader either: they work on half-size targets
//! by drawing with smoothing and offsets, see [`Gpu::mosaic`] and [`Gpu::blur`].
//! A raster filter is drawn as strips of the layer, see [`RasterStrips`]. A 4x4
//! matrix is drawn as a grid of small triangles, see [`crate::render::gpu_project`].
//!
//! The color filter works in HSV, which blending cannot do. On SDL's `gpu` driver, on
//! Vulkan, it is the only part here with a shader of ours, through
//! `SDL_GPURenderState`. Elsewhere only that layer is drawn on the CPU and sent. A
//! direct one, which also filters what is behind it, starts the frame that way.

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use sb_runtime::compose::{Affine, Compose, Placement, page_signs};
use sb_runtime::filter::{self, BlurKernel, FilterOp, MosaicGrid};
use sb_runtime::font::{Font, FontSize};
use sb_runtime::framebuffer::Framebuffer;
use sb_runtime::graphics::{COUNT_BITS, Clip, Dirty, GRP_SIZE, Graphics, PAGES};
use sb_runtime::page;
use sb_runtime::raster::{CpuRasterizer, RasterInput, SceneBackend};
use sb_runtime::scene::{Item, LayerPass, Projection, Scene, SpriteItem, TextItem};
use sb_runtime::settings::Renderer;
use sb_runtime::sprites::attr;
use sb_runtime::text::{self, Cell, FONT_PAGE, USER_CHARS};
use sdl3::render::{Canvas, Texture};
use sdl3::sys::blendmode::{
    SDL_BLENDFACTOR_ONE, SDL_BLENDFACTOR_ONE_MINUS_DST_COLOR, SDL_BLENDFACTOR_ONE_MINUS_SRC_ALPHA,
    SDL_BLENDFACTOR_ZERO, SDL_BLENDMODE_ADD, SDL_BLENDMODE_ADD_PREMULTIPLIED, SDL_BLENDMODE_BLEND,
    SDL_BLENDMODE_BLEND_PREMULTIPLIED, SDL_BLENDMODE_MUL, SDL_BLENDMODE_NONE,
    SDL_BLENDOPERATION_ADD, SDL_BlendMode, SDL_ComposeCustomBlendMode,
};
use sdl3::sys::gpu::{
    SDL_CreateGPUShader, SDL_GPU_SHADERFORMAT_SPIRV, SDL_GPU_SHADERSTAGE_FRAGMENT, SDL_GPUDevice,
    SDL_GPUShader, SDL_GPUShaderCreateInfo, SDL_GetGPUDeviceProperties, SDL_GetGPUShaderFormats,
    SDL_PROP_GPU_DEVICE_NAME_STRING, SDL_ReleaseGPUShader,
};
use sdl3::sys::pixels::{SDL_FColor, SDL_PIXELFORMAT_ARGB8888};
use sdl3::sys::properties::SDL_GetStringProperty;
use sdl3::sys::rect::{SDL_FPoint, SDL_Rect};
use sdl3::sys::render::{
    SDL_CreateGPURenderState, SDL_CreateGPURenderer, SDL_CreateTexture, SDL_DestroyGPURenderState,
    SDL_DestroyRenderer, SDL_DestroyTexture, SDL_FlushRenderer, SDL_GPURenderState,
    SDL_GPURenderStateCreateInfo, SDL_GetGPURendererDevice, SDL_GetRendererName, SDL_RenderClear,
    SDL_RenderGeometry, SDL_RenderPresent, SDL_RenderReadPixels, SDL_Renderer,
    SDL_SetGPURenderState, SDL_SetGPURenderStateFragmentUniforms, SDL_SetRenderClipRect,
    SDL_SetRenderDrawBlendMode, SDL_SetRenderDrawColor, SDL_SetRenderTarget,
    SDL_SetRenderTextureAddressMode, SDL_SetTextureBlendMode, SDL_SetTextureScaleMode,
    SDL_TEXTURE_ADDRESS_AUTO, SDL_TEXTURE_ADDRESS_CLAMP, SDL_TEXTURE_ADDRESS_WRAP,
    SDL_TEXTUREACCESS_STATIC, SDL_TEXTUREACCESS_TARGET, SDL_Texture, SDL_TextureAccess,
    SDL_UpdateTexture, SDL_Vertex,
};
use sdl3::sys::surface::{
    SDL_ConvertSurface, SDL_DestroySurface, SDL_LockSurface, SDL_SCALEMODE_LINEAR,
    SDL_SCALEMODE_NEAREST, SDL_ScaleMode, SDL_Surface, SDL_UnlockSurface,
};
use sdl3::sys::video::SDL_GL_GetProcAddress;
use sdl3::video::Window;

use crate::render::gpu_golden;
use crate::render::gpu_project::{Corner, Plane};

/// Whether the places and texture coordinates of all these vertices are numbers a
/// driver can take. A false comparison catches NaN too. It checks all of them with
/// no branch for each, because a frame nearly always passes.
#[inline]
fn in_reach(verts: &[SDL_Vertex]) -> bool {
    let near = |v: f32| v.abs() < MOST_REACH;
    verts.iter().fold(true, |all, v| {
        all & near(v.position.x) & near(v.position.y) & near(v.tex_coord.x) & near(v.tex_coord.y)
    })
}

/// The reason a frame was left to the CPU.
#[derive(Clone, Copy, Debug)]
enum Reason {
    Raster,
    /// An inverted cell of a font type larger than the atlas's cells.
    Inverted,
    /// An image reaching off a page that does not repeat.
    OffPage,
    /// The fallback glyphs' atlas is full.
    Atlas,
    /// The renderer refused a texture or a blend.
    Refused,
    /// A vertex is NaN, infinite or too far out to hand to a driver.
    OutOfReach,
}

const REASONS: usize = 6;
const REASON_NAMES: [&str; REASONS] = [
    "raster filter",
    "inverted cells",
    "image off the page",
    "atlas full",
    "renderer refused",
    "vertex out of reach",
];

/// The number of vertices handed to the driver at a time. SDL holds them all
/// until it flushes, and then makes one draw of those that go together. Drivers
/// keep the memory a large draw took: on NVIDIA's OpenGL, a frame of 224000
/// vertices in one draw held 700 MiB more than the same frame in draws of
/// 60000 or fewer.
const MOST_VERTICES: usize = 30000;

/// The largest distance from 0 for a vertex's place or texture coordinate. Past
/// this an f32 no longer holds every whole number. The CPU draws such a frame.
const MOST_REACH: f32 = (1 << 24) as f32;

/// The most a pixel may be off in the start-up scene and still be only rounding. An
/// element goes through at most three draws there: on a layer, onto the frame and under
/// FADE. A GPU's blender that truncates where it should round, as a fixed-point
/// blender may, loses up to 1 in each draw and 1 more for the texel's tint.
const FAR_OFF: u32 = 4;

/// The number of frames in a row the renderer may refuse before the path stops asking.
const MOST_REFUSED: u32 = 3;

/// The distance in texels that a sample is moved up for a pixel exactly between
/// two rows of a half-size target. On SmileBASIC 4 the frame's rows count from
/// its bottom, so such a pixel takes the upper row, while a GPU takes the lower.
/// A pixel not exactly between two rows is at least half a frame row away from
/// the line between them, for any size of half-size row (1/1440 of a texel on a
/// frame 720 high), and has to stay on its side.
const ROW_BIAS: f32 = 1.0 / 4096.0;

const WHITE: SDL_FColor = SDL_FColor {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};

/// The distance in texels that a raster filter's sample is moved along the image. A
/// sample on the line between two texels then takes the later one, the same as
/// rounding down does on the CPU, regardless of which way a GPU's interpolation
/// errs.
const RASTER_BIAS: f64 = 1.0 / 512.0;
/// The most quads a raster filter is drawn with: scales that wrap around the frame
/// many times on every line are left to the CPU.
const MOST_RASTER_QUADS: usize = 20000;

/// The most a texel may be off, in frame pixels, in a cell of a 4x4 layer's grid.
const GRID_TOLERANCE: f64 = 0.25;

/// What the GPU's textures are measured in.
const PAGE_SIZE: f32 = GRP_SIZE as f32;
/// The most bytes of a page sent in one call on GLES2 where SDL copies
/// them first, see [`Gpu::page`].
const GLES2_BAND: i32 = 64 << 10;
/// The cells of the atlas of fallback glyphs, up to the larger font's size.
const ATLAS_CELL: u32 = 16;
/// The side length of the atlas of characters for inverted cells.
const INVERTED_SIZE: i32 = 1024;

/// A page as the GPU holds it.
struct Page {
    texture: *mut SDL_Texture,
    /// Tiles that differ from the page and have not been needed yet.
    pending: Dirty,
    /// Whether any are.
    any_pending: bool,
    /// [`Graphics::changes`] of what it holds, which also tells one set of
    /// pages from another.
    changes: u64,
}

/// The texture, blend and wrapping of a run of triangles.
#[derive(Clone, Copy, PartialEq)]
struct Batch {
    /// Null for a plain color, like GRP-1.
    texture: *mut SDL_Texture,
    blend: SDL_BlendMode,
    wrap: bool,
}

/// Time and work over the frames drawn.
#[derive(Default)]
struct Stats {
    drawn: u64,
    /// Walking the scene, making vertices and handing them to SDL.
    build: Duration,
    /// Handing changed pages to SDL.
    pages: Duration,
    page_bytes: u64,
    /// SDL_FlushRenderer: SDL commands turned into driver commands.
    flush: Duration,
    /// Waiting for the GPU to finish, with `sync`.
    wait: Duration,
    vertices: u64,
    batches: u64,
    targets: u64,
    left_to_cpu: [u64; REASONS],
}

/// The difference between two frames: pixel counts, grouped by the
/// largest difference in any of a pixel's channels.
#[derive(Default)]
pub struct Compared {
    frames: u64,
    pixels: u64,
    /// Exactly the same, 1 off, 2 off, more.
    by_diff: [u64; 4],
    alpha_off: u64,
    /// Those with any channel, alpha too, more than [`FAR_OFF`] off.
    far: u64,
    /// Those with alpha more than 2 off.
    alpha_more: u64,
    /// The largest difference of any color channel.
    largest: u32,
    /// The frame with the most pixels differing by more than 2.
    worst: Worst,
    /// The number of those pixels, and of pixels that differ at all, in the
    /// dumped frame.
    dumped: (u64, u64),
}

#[derive(Default)]
struct Worst {
    pixels: u64,
    frame: u64,
    /// The first such pixel.
    first: Option<Mismatch>,
}

/// A pixel where the CPU and GPU frames differ, and the two colors there.
#[derive(Clone, Copy)]
struct Mismatch {
    x: u32,
    y: u32,
    cpu: u32,
    gpu: u32,
}

/// The color filter's shader, on a GPU device that can take it.
struct ColorFilter {
    device: *mut SDL_GPUDevice,
    shader: *mut SDL_GPUShader,
    state: *mut SDL_GPURenderState,
}

/// The color filter's compiled shader; see shaders/README.md.
static COLOR_FILTER_SPIRV: &[u8] = include_bytes!("../../shaders/color_filter.frag.spv");

impl ColorFilter {
    /// None when the renderer has no GPU device, or one that refuses the filter.
    /// The filter then stays on the CPU.
    fn new(renderer: *mut SDL_Renderer) -> Option<ColorFilter> {
        // SAFETY: the renderer is valid, and the device belongs to it. The call
        // copies the shader's code, and what is made here is released in Drop
        // before the renderer and the device.
        unsafe {
            let device = SDL_GetGPURendererDevice(renderer);
            if device.is_null() {
                sdl3::sys::error::SDL_ClearError();
                return None;
            }
            if SDL_GetGPUShaderFormats(device) & SDL_GPU_SHADERFORMAT_SPIRV == 0 {
                return None;
            }
            let info = SDL_GPUShaderCreateInfo {
                code_size: COLOR_FILTER_SPIRV.len(),
                code: COLOR_FILTER_SPIRV.as_ptr(),
                entrypoint: c"main".as_ptr(),
                format: SDL_GPU_SHADERFORMAT_SPIRV,
                stage: SDL_GPU_SHADERSTAGE_FRAGMENT,
                num_samplers: 1,
                num_storage_textures: 0,
                num_storage_buffers: 0,
                num_uniform_buffers: 1,
                ..Default::default()
            };
            let shader = SDL_CreateGPUShader(device, &info);
            if shader.is_null() {
                eprintln!("SB_GPU: the color filter's shader was refused");
                return None;
            }
            let info = SDL_GPURenderStateCreateInfo {
                fragment_shader: shader,
                ..Default::default()
            };
            let state = SDL_CreateGPURenderState(renderer, &info);
            if state.is_null() {
                SDL_ReleaseGPUShader(device, shader);
                eprintln!("SB_GPU: the color filter's render state was refused");
                return None;
            }
            Some(ColorFilter {
                device,
                shader,
                state,
            })
        }
    }
}

/// The character an inverted cell shows, in the size of a font type. For a
/// user-defined character it depends on where TPAGE's page is.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct InvertedGlyph {
    code: u16,
    font_type: u32,
    page: i32,
    origin: (i32, i32),
}

pub struct Gpu {
    renderer: *mut SDL_Renderer,
    /// The path has its own renderer, with no window, to destroy with it.
    alone: bool,
    frame: *mut SDL_Texture,
    /// The target a composed layer is drawn on first.
    layer: *mut SDL_Texture,
    /// The target a filter draws into, which then replaces the texture it read.
    spare: *mut SDL_Texture,
    /// The hint and completion list of DIRECT mode, over the frame. Made when
    /// first shown, with a copy of its content to tell whether it changed.
    overlay: *mut SDL_Texture,
    overlay_holds: Vec<u32>,
    /// The target that text screens on a 4x4 layer are drawn on before they go
    /// through the layer. Made when first needed, and as large as any size
    /// needed so far.
    flat: *mut SDL_Texture,
    flat_size: (u32, u32),
    /// The most a 4x4 layer's image may be off inside a cell, in frame pixels.
    grid_tolerance: f64,
    /// Half the frame's size, for mosaic and blur; made when one is first
    /// used. The second holds what a pass of a blur makes of the first.
    half: [*mut SDL_Texture; 2],
    /// Adds all four channels.
    add_all: SDL_BlendMode,
    /// Scales all four channels down by the source's alpha.
    scale_down: SDL_BlendMode,
    /// Sets the target's alpha to the source's alpha, and leaves its colors.
    set_alpha: SDL_BlendMode,
    color_filter: Option<ColorFilter>,
    /// When there is no shader, draws what has a color filter, and the result is
    /// sent on `from_cpu`. Both are made when first needed.
    cpu: Option<CpuRasterizer>,
    from_cpu: *mut SDL_Texture,
    size: (u32, u32),
    pages: [Option<Page>; PAGES],
    atlas: *mut SDL_Texture,
    /// The place of each fallback glyph on the atlas.
    atlas_at: HashMap<(u16, u32), (u32, u32)>,
    /// The characters of inverted cells, made when first needed. They stay until
    /// a page they may come from changes.
    inverted: *mut SDL_Texture,
    inverted_at: HashMap<InvertedGlyph, (u32, u32)>,
    inverted_from: [u64; 2],
    /// FADE's color, with the darkening beside a subprogram included. It keeps
    /// the frame's alpha.
    fade_blend: SDL_BlendMode,
    screen: SDL_BlendMode,
    verts: Vec<SDL_Vertex>,
    /// The number of vertices that SDL holds.
    queued: usize,
    batch: Batch,
    /// The scaling of the frame texture.
    scale: Option<SDL_ScaleMode>,
    sync: bool,
    /// The renderer's driver is OpenGL or OpenGL ES.
    on_gl: bool,
    on_gles2: bool,
    /// Compares every so many frames drawn.
    check_every: Option<u64>,
    dump: Option<String>,
    self_test_took: Duration,
    /// SDL has refused something since the frame began.
    failed: bool,
    /// A vertex out of reach came up since the frame began.
    out_of_reach: bool,
    refused_in_a_row: u32,
    compared: Compared,
    stats: Stats,
}

fn fcolor(c: u32) -> SDL_FColor {
    let ch = |shift: u32| (c >> shift & 0xFF) as f32 / 255.0;
    SDL_FColor {
        r: ch(16),
        g: ch(8),
        b: ch(0),
        a: ch(24),
    }
}

/// Whether a color's alpha is zero.
#[inline]
fn is_clear(color: u32) -> bool {
    color >> 24 == 0
}

/// The product of two colors, kept unrounded.
fn fcolor2(c1: u32, c2: u32) -> SDL_FColor {
    let ch = |shift: u32| {
        let (a, b) = ((c1 >> shift & 0xFF) as f32, (c2 >> shift & 0xFF) as f32);
        a * b / (255.0 * 255.0)
    };
    SDL_FColor {
        r: ch(16),
        g: ch(8),
        b: ch(0),
        a: ch(24),
    }
}

/// The color drawn over the frame with [`Gpu::fade_blend`]: FADE's `c` times its
/// alpha `a`, and the frame times `1 - a`, both times the part the darkening leaves,
/// `D`. It is one draw, so that it rounds once: light `c*a*D`, and an alpha of
/// `1 - (1-a)*D`.
fn fade_color(fade: u32, dimmed: bool) -> SDL_FColor {
    const DIM: f32 = sb_runtime::screen::DIM as f32 / 255.0;
    let c = fcolor(fade);
    let d = if dimmed { DIM } else { 1.0 };
    SDL_FColor {
        r: c.r * c.a * d,
        g: c.g * c.a * d,
        b: c.b * c.a * d,
        a: 1.0 - (1.0 - c.a) * d,
    }
}

/// The distance in texels that a sample is moved along the image to settle a
/// tie: more than a GPU's interpolation error, and too little to matter
/// elsewhere.
const TIE_BIAS: f64 = 1.0 / 128.0;
/// The distance in pixels that an element that can tie is moved down on the
/// frame. A pixel with an edge through its center then belongs to the element
/// if that edge is the bottom one, not the top, as on SmileBASIC 4. It is one
/// step of the grid that GPUs usually snap vertices to.
const COVER_BIAS: f64 = 1.0 / 256.0;

/// The sampling of the image at an element's corners.
#[derive(Clone, Copy)]
struct Sampling {
    /// Added to each corner on the image.
    shift: (f64, f64),
    /// Added to each corner on the frame.
    down: f64,
}

/// The [`Sampling`] of an element that `matrix` places and that is `size`
/// long on the image. Its texels are `texel` of its units, and its page
/// coordinates run along it as `page` says.
fn sampling(matrix: &Affine, size: (i32, i32), texel: f64, page: (f64, f64)) -> Sampling {
    const NONE: Sampling = Sampling {
        shift: (0.0, 0.0),
        down: 0.0,
    };
    let place = Placement {
        matrix: *matrix,
        clip: None,
        add: false,
    };
    if place.is_aligned() {
        return NONE;
    }
    let (sx, sy) = place.tie_sides(size, page);
    let Some(inv) = matrix.inverse().filter(|_| (sx, sy) != (0.0, 0.0)) else {
        return NONE;
    };
    // Moving the element down moves what is under each pixel: the first
    // part keeps it in place.
    Sampling {
        shift: (
            sx * TIE_BIAS * texel + inv.b * COVER_BIAS,
            sy * TIE_BIAS * texel + inv.d * COVER_BIAS,
        ),
        down: COVER_BIAS,
    }
}

impl Compared {
    /// Whether at most this share of the pixels is off by more than 2, and almost
    /// none has an alpha off by that much. Rounding moves alpha by 1 on some GPUs,
    /// and no more.
    pub fn within(&self, share: f64) -> bool {
        let pixels = self.pixels.max(1) as f64;
        self.by_diff[3] as f64 <= share * pixels && self.alpha_more as f64 <= 0.001 * pixels
    }

    /// Whether at most this share of the pixels is off by more than [`FAR_OFF`],
    /// which rounding alone cannot cause on the start-up scene, however a driver
    /// rounds.
    pub fn near(&self, share: f64) -> bool {
        self.pixels > 0 && self.far as f64 <= share * self.pixels as f64
    }

    pub fn summary(&self) -> String {
        let [_, one, two, more] = self.by_diff;
        format!(
            "{} {one} {two} {more}, far {}, alpha {}; {}",
            self.pixels, self.far, self.alpha_off, self.largest
        )
    }
}

impl Gpu {
    /// A path on `renderer` that checks each frame against the CPU, to try scenes.
    pub fn comparing(renderer: *mut SDL_Renderer) -> Option<Gpu> {
        Gpu::on(
            renderer,
            renderer_on_gl(renderer),
            false,
            false,
            Some(1),
            None,
        )
    }

    /// Returns the results compared so far, and clears them.
    pub fn take_compared(&mut self) -> Compared {
        std::mem::take(&mut self.compared)
    }

    /// The path for a subprogram's screens, beside this one for the main screens,
    /// on the same renderer. None when this one has no window to show them in.
    pub fn for_sub(&self) -> Option<Gpu> {
        if self.alone {
            return None;
        }
        Gpu::on(
            self.renderer,
            self.on_gl,
            false,
            self.sync,
            self.check_every,
            None,
        )
    }

    /// The path if `SB_GPU`, or else the setting, asks for it and `canvas` can take
    /// it, and a short note on who draws and why. The start-up test draws with
    /// `font`.
    pub fn start(canvas: &Canvas<Window>, setting: Renderer, font: &Font) -> (Option<Gpu>, String) {
        let spec = match (std::env::var("SB_GPU"), setting) {
            (Ok(spec), _) if spec.is_empty() || spec == "0" => {
                return (None, "CPU (SB_GPU)".to_string());
            }
            (Ok(spec), _) => spec,
            (Err(_), Renderer::Cpu) => return (None, "CPU (setting)".to_string()),
            (Err(_), Renderer::Auto) => "1".to_string(),
        };
        match Gpu::try_start(canvas, &spec, font) {
            Ok(gpu) => {
                let on = format!("GPU ({})", gpu.driver_name(canvas));
                (Some(gpu), on)
            }
            Err(why) => {
                eprintln!("SB_GPU: staying on the CPU: {why}");
                // The self-test's measurements are for the log.
                let short = why.split(',').next().unwrap_or(&why);
                (None, format!("CPU ({short})"))
            }
        }
    }

    fn driver_name(&self, canvas: &Canvas<Window>) -> String {
        match self.alone {
            true => "alone".to_string(),
            false => canvas.renderer_name.clone(),
        }
    }

    fn try_start(canvas: &Canvas<Window>, spec: &str, font: &Font) -> Result<Gpu, String> {
        // Drawing triangles there would only be the CPU again, less exact.
        if canvas.renderer_name == "software" {
            return Err("software renderer".to_string());
        }
        let alone = std::env::var_os("SB_GPU_ALONE").is_some();
        let renderer = match alone {
            // SAFETY: SDL makes the device, with no window to present to.
            true => unsafe { SDL_CreateGPURenderer(null_mut(), null_mut()) },
            false => canvas.raw(),
        };
        if renderer.is_null() {
            return Err("no renderer for GPU rendering".to_string());
        }
        let check_every = match spec.split_once(':') {
            Some(("check", n)) => Some(n.parse().unwrap_or(1).max(1)),
            None if spec == "check" => Some(1),
            _ => None,
        };
        let on_gl = !alone && canvas.renderer_name.starts_with("opengl");
        let dump = std::env::var("SB_GPU_DUMP").ok();
        let test = std::env::var("SB_GPU_TEST").unwrap_or_default();
        let trial = match test.as_str() {
            "off" => Ok(Duration::ZERO),
            "fail" => Err("told to fail".to_string()),
            _ => gpu_golden::self_test(renderer, font),
        };
        let took = match trial {
            Ok(took) => took,
            Err(why) => {
                if alone {
                    // SAFETY: it was made above, for this path alone.
                    unsafe { SDL_DestroyRenderer(renderer) };
                }
                return Err(format!("start-up test failed, {why}"));
            }
        };
        let gpu = Gpu::on(renderer, on_gl, alone, spec == "sync", check_every, dump);
        let mut gpu = gpu.ok_or("no path".to_string())?;
        gpu.self_test_took = took;
        Ok(gpu)
    }

    fn on(
        renderer: *mut SDL_Renderer,
        on_gl: bool,
        alone: bool,
        sync: bool,
        check_every: Option<u64>,
        dump: Option<String>,
    ) -> Option<Gpu> {
        let screen = SDL_ComposeCustomBlendMode(
            SDL_BLENDFACTOR_ONE_MINUS_DST_COLOR,
            SDL_BLENDFACTOR_ONE,
            SDL_BLENDOPERATION_ADD,
            SDL_BLENDFACTOR_ZERO,
            SDL_BLENDFACTOR_ONE,
            SDL_BLENDOPERATION_ADD,
        );
        Some(Gpu {
            renderer,
            alone,
            frame: null_mut(),
            layer: null_mut(),
            spare: null_mut(),
            overlay: null_mut(),
            overlay_holds: Vec::new(),
            flat: null_mut(),
            flat_size: (0, 0),
            grid_tolerance: std::env::var("SB_GPU_TOL")
                .ok()
                .and_then(|t| t.parse().ok())
                .unwrap_or(GRID_TOLERANCE),
            half: [null_mut(); 2],
            add_all: SDL_ComposeCustomBlendMode(
                SDL_BLENDFACTOR_ONE,
                SDL_BLENDFACTOR_ONE,
                SDL_BLENDOPERATION_ADD,
                SDL_BLENDFACTOR_ONE,
                SDL_BLENDFACTOR_ONE,
                SDL_BLENDOPERATION_ADD,
            ),
            scale_down: SDL_ComposeCustomBlendMode(
                SDL_BLENDFACTOR_ZERO,
                SDL_BLENDFACTOR_ONE_MINUS_SRC_ALPHA,
                SDL_BLENDOPERATION_ADD,
                SDL_BLENDFACTOR_ZERO,
                SDL_BLENDFACTOR_ONE_MINUS_SRC_ALPHA,
                SDL_BLENDOPERATION_ADD,
            ),
            set_alpha: SDL_ComposeCustomBlendMode(
                SDL_BLENDFACTOR_ZERO,
                SDL_BLENDFACTOR_ONE,
                SDL_BLENDOPERATION_ADD,
                SDL_BLENDFACTOR_ONE,
                SDL_BLENDFACTOR_ZERO,
                SDL_BLENDOPERATION_ADD,
            ),
            color_filter: ColorFilter::new(renderer),
            cpu: None,
            from_cpu: null_mut(),
            size: (0, 0),
            pages: [const { None }; PAGES],
            atlas: null_mut(),
            atlas_at: HashMap::new(),
            inverted: null_mut(),
            inverted_at: HashMap::new(),
            inverted_from: [0; 2],
            fade_blend: SDL_ComposeCustomBlendMode(
                SDL_BLENDFACTOR_ONE,
                SDL_BLENDFACTOR_ONE_MINUS_SRC_ALPHA,
                SDL_BLENDOPERATION_ADD,
                SDL_BLENDFACTOR_ZERO,
                SDL_BLENDFACTOR_ONE,
                SDL_BLENDOPERATION_ADD,
            ),
            screen,
            verts: Vec::new(),
            queued: 0,
            batch: Batch {
                texture: null_mut(),
                blend: SDL_BLENDMODE_NONE,
                wrap: false,
            },
            scale: None,
            sync,
            on_gl,
            on_gles2: on_gl && renderer_is_gles2(renderer),
            check_every,
            dump,
            self_test_took: Duration::ZERO,
            failed: false,
            out_of_reach: false,
            refused_in_a_row: 0,
            compared: Compared::default(),
            stats: Stats::default(),
        })
    }

    fn leave(&mut self, reason: Reason) {
        self.stats.left_to_cpu[reason as usize] += 1;
        if matches!(reason, Reason::Refused) {
            self.refused_in_a_row += 1;
        }
    }

    /// Whether the renderer has refused enough frames in a row to stop asking it.
    /// Each refused frame costs the work of the GPU and then of the CPU, for a frame
    /// the CPU could have drawn alone.
    pub fn given_up(&self) -> bool {
        self.refused_in_a_row >= MOST_REFUSED
    }

    /// A texture of the frame's format, or null if it was refused. SDL's OpenGL
    /// driver checks glGetError only in a debug context, so otherwise a target the
    /// driver could not hold would show as black here.
    fn make_texture(&self, access: SDL_TextureAccess, w: i32, h: i32) -> *mut SDL_Texture {
        if !self.gles2_can_hold(w, h) {
            return null_mut();
        }
        // SAFETY: the renderer outlives `self`.
        let texture =
            unsafe { SDL_CreateTexture(self.renderer, SDL_PIXELFORMAT_ARGB8888, access, w, h) };
        if !texture.is_null() && self.gl_out_of_memory() {
            // SAFETY: it was just made, and nothing uses it.
            unsafe { SDL_DestroyTexture(texture) };
            return null_mut();
        }
        texture
    }

    /// Whether a texture of this size fits on SDL's GLES2 driver, asked of GL first.
    /// When that driver checks glGetError, SDL 3.4.18 handles GL_OUT_OF_MEMORY in
    /// `GLES2_CreateTexture` by freeing its data twice, which aborts the emulator.
    fn gles2_can_hold(&self, w: i32, h: i32) -> bool {
        !self.on_gles2 || gles2_can_hold(w, h)
    }

    /// Whether GL has run out of memory since this was last asked. It asks only on
    /// a GL driver, whose context SDL has just made current for the same renderer.
    fn gl_out_of_memory(&self) -> bool {
        self.on_gl && gl_out_of_memory()
    }

    /// Fills the textures that hold a frame the way a device that loses them would
    /// leave them, to test the frontend's response with `SB_UI_BENCH`.
    pub fn scribble(&mut self) {
        for texture in [self.frame, self.layer, self.spare] {
            if !texture.is_null() {
                self.target(texture);
                self.clear(0xFFFF00FF);
            }
        }
        self.done();
    }

    /// The frame it drew, to scale as `linear` says. Valid until the
    /// frame's size changes. It must not be destroyed.
    pub fn view(&mut self, linear: bool) -> Option<ManuallyDrop<Texture<'static>>> {
        if self.frame.is_null() || self.alone {
            return None;
        }
        let scale = match linear {
            true => SDL_SCALEMODE_LINEAR,
            false => SDL_SCALEMODE_NEAREST,
        };
        // SAFETY: the frame texture belongs to this renderer and lives as long
        // as `self`; ManuallyDrop keeps the wrapper from destroying it.
        unsafe {
            if self.scale != Some(scale) {
                // A filter may have swapped the frame for another target.
                SDL_SetTextureBlendMode(self.frame, SDL_BLENDMODE_NONE);
                SDL_SetTextureScaleMode(self.frame, scale);
                self.scale = Some(scale);
            }
            Some(ManuallyDrop::new(Texture::from_raw(self.frame)))
        }
    }

    /// The frame, smoothed and premultiplied, to be drawn unchanged over what is
    /// there, like a subprogram's frame. Valid on the same terms as [`Gpu::view`].
    pub fn premultiplied_view(&mut self) -> Option<ManuallyDrop<Texture<'static>>> {
        let view = self.view(true)?;
        // SAFETY: the frame texture belongs to this renderer. view() sets its
        // mode again when something else, such as a filter, may have changed it.
        unsafe { SDL_SetTextureBlendMode(self.frame, SDL_BLENDMODE_BLEND_PREMULTIPLIED) };
        Some(view)
    }

    /// The name of the device it runs on, to tell results apart, if SDL can give it.
    fn device_name(&self) -> String {
        const GL_RENDERER: u32 = 0x1F01;
        // SAFETY: the renderer outlives `self`; the device and the GL function
        // are the ones it uses, on this thread, and the strings they return are
        // copied immediately. A renderer not on GL has no such function current,
        // so it is asked for only on GL renderers.
        unsafe {
            let device = SDL_GetGPURendererDevice(self.renderer);
            if !device.is_null() {
                let props = SDL_GetGPUDeviceProperties(device);
                let name = SDL_GetStringProperty(props, SDL_PROP_GPU_DEVICE_NAME_STRING, null());
                return text_of(name);
            }
            if let Some(get) = SDL_GL_GetProcAddress(c"glGetString".as_ptr()).filter(|_| self.on_gl)
            {
                let get: extern "C" fn(u32) -> *const std::ffi::c_char = std::mem::transmute(get);
                return text_of(get(GL_RENDERER));
            }
        }
        "unknown".to_string()
    }

    /// Prints what it drew and what it left to the CPU, and why.
    pub fn report(&self, name: &str) {
        println!("{name:9} device {}", self.device_name());
        if self.self_test_took > Duration::ZERO {
            println!("{name:9} self-test took {:.1?}", self.self_test_took);
        }
        let s = &self.stats;
        let n = s.drawn.max(1);
        let per = |d: Duration| d / n as u32;
        println!(
            "{name:9} {} frames drawn: build {:.3?}, pages {:.3?} ({:.1} MB), flush {:.3?}, wait {:.3?}; \
             {} vertices, {} batches, {} target switches per frame",
            s.drawn,
            per(s.build),
            per(s.pages),
            s.page_bytes as f64 / n as f64 / 1e6,
            per(s.flush),
            per(s.wait),
            s.vertices / n,
            s.batches / n,
            s.targets / n,
        );
        let label = name;
        for (n, what) in s.left_to_cpu.iter().zip(REASON_NAMES) {
            if *n > 0 {
                println!("{label:9} {n} frames on the CPU: {what}");
            }
        }
        let c = &self.compared;
        if c.frames > 0 {
            let [same, one, two, more] = c.by_diff;
            let name = if name == "gpu" { "compared" } else { name };
            println!(
                "{name:9} {} frames, {} pixels: same {same}, 1 off {one}, 2 off {two}, more {more}; alpha off {}; at most {} off",
                c.frames, c.pixels, c.alpha_off, c.largest,
            );
            if let Some(Mismatch { x, y, cpu, gpu }) = c.worst.first {
                println!(
                    "{name:9} worst frame {}: {} pixels more than 2 off, the first at \
                     {x},{y}: CPU {cpu:08X}, GPU {gpu:08X}",
                    c.worst.frame, c.worst.pixels,
                );
            }
        }
    }

    fn target(&mut self, texture: *mut SDL_Texture) {
        self.flush();
        self.stats.targets += 1;
        // SAFETY: the renderer outlives `self`, and the texture is one of its
        // own targets or null.
        self.failed |= !unsafe { SDL_SetRenderTarget(self.renderer, texture) };
    }

    /// Passes the gathered triangles to SDL.
    fn flush(&mut self) {
        if self.verts.is_empty() {
            return;
        }
        // Every vertex passes here on its way to the driver. If one is out
        // of reach, the CPU draws the whole frame, so the two paths cannot
        // disagree about it. The CPU's picture shows nothing for a matrix
        // holding NaN, the same as SmileBASIC 4.
        if !in_reach(&self.verts) {
            self.out_of_reach = true;
            self.verts.clear();
            return;
        }
        let Batch {
            texture,
            blend,
            wrap,
        } = self.batch;
        let address = match wrap {
            true => SDL_TEXTURE_ADDRESS_WRAP,
            false => SDL_TEXTURE_ADDRESS_CLAMP,
        };
        // SAFETY: the renderer outlives `self`, the texture is one of its
        // own or null, and the vertices are copied by the call.
        let drawn = unsafe {
            let blends = match texture.is_null() {
                true => SDL_SetRenderDrawBlendMode(self.renderer, blend),
                false => SDL_SetTextureBlendMode(texture, blend),
            };
            SDL_SetRenderTextureAddressMode(self.renderer, address, address);
            blends
                && SDL_RenderGeometry(
                    self.renderer,
                    texture,
                    self.verts.as_ptr(),
                    self.verts.len() as i32,
                    null(),
                    0,
                )
        };
        self.failed |= !drawn;
        self.stats.vertices += self.verts.len() as u64;
        self.stats.batches += 1;
        self.queued += self.verts.len();
        self.verts.clear();
        if self.queued >= MOST_VERTICES {
            self.queued = 0;
            // SAFETY: the renderer outlives `self`.
            unsafe { SDL_FlushRenderer(self.renderer) };
        }
    }

    /// Makes sure what follows goes in a batch of this kind.
    #[inline]
    fn batch(&mut self, batch: Batch) {
        if self.batch != batch {
            self.flush();
            self.batch = batch;
        }
    }

    /// Two triangles; the corners go around the quad.
    #[inline]
    fn quad(&mut self, corners: [(f64, f64); 4], uv: [(f64, f64); 4], color: SDL_FColor) {
        let w = self.size.0 as f64;
        let h = self.size.1 as f64;
        let lo_x = corners.iter().fold(f64::MAX, |m, c| m.min(c.0));
        let hi_x = corners.iter().fold(f64::MIN, |m, c| m.max(c.0));
        let lo_y = corners.iter().fold(f64::MAX, |m, c| m.min(c.1));
        let hi_y = corners.iter().fold(f64::MIN, |m, c| m.max(c.1));
        if hi_x <= 0.0 || hi_y <= 0.0 || lo_x >= w || lo_y >= h {
            return;
        }
        let vertex = |i: usize| SDL_Vertex {
            position: SDL_FPoint {
                x: corners[i].0 as f32,
                y: corners[i].1 as f32,
            },
            color,
            tex_coord: SDL_FPoint {
                x: uv[i].0 as f32 / PAGE_SIZE,
                y: uv[i].1 as f32 / PAGE_SIZE,
            },
        };
        let (a, b, c, d) = (vertex(0), vertex(1), vertex(2), vertex(3));
        self.verts.extend_from_slice(&[a, b, c, a, c, d]);
        if self.verts.len() >= MOST_VERTICES {
            self.flush();
        }
    }

    /// The texture of a page that is not blank, up to date in `area`, or in the
    /// whole page when `area` is None. A part no element reads is not sent
    /// until one does.
    fn page(
        &mut self,
        grp: &Graphics,
        page: usize,
        area: Option<Clip>,
    ) -> Result<*mut SDL_Texture, Reason> {
        let changes = grp.changes(page);
        if self.pages[page].is_none() {
            let texture = self.make_texture(SDL_TEXTUREACCESS_STATIC, GRP_SIZE, GRP_SIZE);
            if texture.is_null() {
                return Err(Reason::Refused);
            }
            // SAFETY: the texture was just made, so it is valid.
            unsafe { SDL_SetTextureScaleMode(texture, SDL_SCALEMODE_NEAREST) };
            self.pages[page] = Some(Page {
                texture,
                pending: Dirty::default(),
                any_pending: false,
                // Matches no set of pages, so all of it is sent.
                changes: !changes,
            });
        }
        let on_gles2 = self.on_gles2;
        let held = self.pages[page].as_mut().ok_or(Reason::Refused)?;
        if held.changes != changes {
            // Another set of pages counts from elsewhere, and its marks say
            // nothing about what this texture holds.
            let dirty = grp.take_dirty(page);
            match held.changes >> COUNT_BITS == changes >> COUNT_BITS {
                true => held.pending.add(dirty),
                false => held.pending = Dirty::ALL,
            }
            held.any_pending = !held.pending.is_empty();
            held.changes = changes;
        }
        if !held.any_pending {
            return Ok(held.texture);
        }
        let start = Instant::now();
        let send = match area {
            Some(area) => held.pending.take_area(area),
            None => std::mem::take(&mut held.pending),
        };
        held.any_pending = !held.pending.is_empty();
        let pixels = grp.page(page).raw();
        let pitch = (page::STRIDE * 4) as i32;
        let mut bytes = 0;
        let mut failed = false;
        send.for_each_area(|area| {
            let (w, h) = (area.x1 - area.x0 + 1, area.y1 - area.y0 + 1);
            // SDL's GLES2 driver cannot unpack rows with their own pitch.
            // It first copies the rectangle to a buffer it allocates,
            // 16 MiB for a whole page. In bands, that buffer stays small
            // and in the cache, where the driver reads it back.
            let band = match on_gles2 && pitch != w * 4 {
                true => (GLES2_BAND / (w * 4)).max(1),
                false => h,
            };
            let mut y = area.y0;
            while y <= area.y1 {
                let rows = band.min(area.y1 + 1 - y);
                let rect = SDL_Rect {
                    x: area.x0,
                    y,
                    w,
                    h: rows,
                };
                let first = &pixels[page::at(area.x0 as usize, y as usize)..];
                // SAFETY: the page is GRP_SIZE square, like the texture, with
                // its rows `pitch` bytes apart, and the rectangle is inside it.
                failed |= !unsafe {
                    SDL_UpdateTexture(held.texture, &rect, first.as_ptr().cast(), pitch)
                };
                y += rows;
            }
            bytes += w as usize * h as usize * 4;
        });
        self.failed |= failed;
        self.stats.pages += start.elapsed();
        self.stats.page_bytes += bytes as u64;
        if bytes > 0 {
            crate::bench::uploaded(bytes);
        }
        Ok(held.texture)
    }

    /// The place on the atlas of a glyph that has no place on the font page.
    fn atlas_glyph(
        &mut self,
        font: &sb_runtime::font::Font,
        code: u16,
        size: FontSize,
    ) -> Result<(u32, u32), Reason> {
        let ft = size as u32;
        if let Some(&at) = self.atlas_at.get(&(code, ft)) {
            return Ok(at);
        }
        if self.atlas.is_null() {
            self.atlas = self.make_texture(SDL_TEXTUREACCESS_STATIC, GRP_SIZE, GRP_SIZE);
            if self.atlas.is_null() {
                return Err(Reason::Refused);
            }
            // SAFETY: the texture was just made, so it is valid.
            unsafe { SDL_SetTextureScaleMode(self.atlas, SDL_SCALEMODE_NEAREST) };
        }
        let across = GRP_SIZE as u32 / ATLAS_CELL;
        let n = self.atlas_at.len() as u32;
        if n >= across * across {
            return Err(Reason::Atlas);
        }
        let at = (n % across * ATLAS_CELL, n / across * ATLAS_CELL);
        let mut pixels = [0_u32; (ATLAS_CELL * ATLAS_CELL) as usize];
        for y in 0..ft {
            for x in 0..ft {
                pixels[(y * ATLAS_CELL + x) as usize] = font.pixel(code, size, x, y);
            }
        }
        let rect = SDL_Rect {
            x: at.0 as i32,
            y: at.1 as i32,
            w: ft as i32,
            h: ft as i32,
        };
        // SAFETY: `pixels` holds the rectangle at this pitch.
        unsafe {
            SDL_UpdateTexture(
                self.atlas,
                &rect,
                pixels.as_ptr().cast(),
                (ATLAS_CELL * 4) as i32,
            )
        };
        self.atlas_at.insert((code, ft), at);
        Ok(at)
    }

    fn sprite(
        &mut self,
        s: &SpriteItem,
        grp: &Graphics,
        through: Option<(&[f64; 16], u32)>,
    ) -> Result<(), Reason> {
        if s.shows_nothing() {
            return Ok(());
        }
        let m = &s.matrix;
        let (w, h) = (f64::from(s.w), f64::from(s.h));
        let quarter = s.attr & attr::ROTATION;
        let (bw, bh) = if quarter % 2 == 1 { (h, w) } else { (w, h) };
        let white = s.page < 0;
        let on_page = |at: i32, size: i32| at >= 0 && at + size <= GRP_SIZE;
        if !white && !s.repeat && !(on_page(s.u, s.w) && on_page(s.v, s.h)) {
            return Err(Reason::OffPage);
        }
        // A point of the shown rectangle, on the page. Like the CPU's
        // page_xy, but for points: the image is flipped, then turned.
        let page_xy = |lx: f64, ly: f64| {
            let (mut ix, mut iy) = match quarter {
                0 => (lx, ly),
                1 => (ly, h - lx),
                2 => (w - lx, h - ly),
                _ => (w - ly, lx),
            };
            if s.attr & attr::REVH != 0 {
                ix = w - ix;
            }
            if s.attr & attr::REVV != 0 {
                iy = h - iy;
            }
            (f64::from(s.u) + ix, f64::from(s.v) + iy)
        };
        let page = page_signs(
            s.attr & attr::ROTATION,
            s.attr & attr::REVH != 0,
            s.attr & attr::REVV != 0,
        );
        let on = sampling(m, (bw as i32, bh as i32), 1.0, page);
        let (sx, sy) = on.shift;
        let texture = match usize::try_from(s.page) {
            Ok(p) => {
                // A tie can read a texel just off the image.
                let area = (!s.repeat).then(|| {
                    let tie = i32::from(on.shift != (0.0, 0.0));
                    let last = GRP_SIZE - 1;
                    let (x0, y0) = ((s.u - tie).max(0), (s.v - tie).max(0));
                    let (x1, y1) = (
                        (s.u + s.w - 1 + tie).min(last),
                        (s.v + s.h - 1 + tie).min(last),
                    );
                    Clip::new(x0, y0, x1, y1)
                });
                self.page(grp, p, area)?
            }
            Err(_) => null_mut(),
        };
        let blend = match s.attr & attr::ADD != 0 {
            true => SDL_BLENDMODE_ADD,
            false => SDL_BLENDMODE_BLEND,
        };
        self.batch(Batch {
            texture,
            blend,
            wrap: s.repeat && !white,
        });
        if let Some((matrix, sample)) = through {
            // A projected element has no rule for ties on the CPU.
            if let Some(plane) = Plane::new(matrix, sample, m, self.size) {
                let uv = |x: f64, y: f64| {
                    let (u, v) = page_xy(x, y);
                    (u / f64::from(PAGE_SIZE), v / f64::from(PAGE_SIZE))
                };
                self.triangles(&plane, (bw, bh), uv, fcolor(s.color));
            }
            return Ok(());
        }
        let at = |lx: f64, ly: f64| {
            let (x, y) = m.apply(lx, ly);
            (x, y + on.down)
        };
        self.quad(
            [at(0.0, 0.0), at(bw, 0.0), at(bw, bh), at(0.0, bh)],
            [
                page_xy(sx, sy),
                page_xy(bw + sx, sy),
                page_xy(bw + sx, bh + sy),
                page_xy(sx, bh + sy),
            ],
            fcolor(s.color),
        );
        Ok(())
    }

    fn text(&mut self, t: &TextItem, cells: &[Cell], input: &RasterInput) -> Result<(), Reason> {
        if t.empty {
            return Ok(());
        }
        let m = &t.matrix;
        let grp = input.grp;
        let (cs, ft) = (f64::from(t.char_size), t.font_type);
        let blend = match t.add {
            true => SDL_BLENDMODE_ADD,
            false => SDL_BLENDMODE_BLEND,
        };
        let size_on_image = (t.char_size as i32, t.char_size as i32);
        let on = sampling(m, size_on_image, cs / f64::from(ft), (1.0, 1.0));
        // The corners of a cell on its glyph, for each ATTR. Like the CPU's
        // draw_turned, the character is flipped, then turned.
        let scale = f64::from(ft) / cs;
        let mut corners = [[(0.0, 0.0); 4]; 16];
        for (a, out) in corners.iter_mut().enumerate() {
            let a = a as u16;
            let page = page_signs(
                i32::from(a & text::attr::ROTATION),
                a & text::attr::REVH != 0,
                a & text::attr::REVV != 0,
            );
            let on = sampling(m, size_on_image, cs / f64::from(ft), page);
            let point = |lx: f64, ly: f64| {
                let (px, py) = (lx + on.shift.0, ly + on.shift.1);
                let (mut px, mut py) = match a & text::attr::ROTATION {
                    0 => (px, py),
                    1 => (py, cs - px),
                    2 => (cs - px, cs - py),
                    _ => (cs - py, px),
                };
                if a & text::attr::REVH != 0 {
                    px = cs - px;
                }
                if a & text::attr::REVV != 0 {
                    py = cs - py;
                }
                (px * scale, py * scale)
            };
            *out = [
                point(0.0, 0.0),
                point(cs, 0.0),
                point(cs, cs),
                point(0.0, cs),
            ];
        }
        let size = match ft {
            8 => Some(FontSize::Small),
            16 => Some(FontSize::Large),
            _ => None,
        };
        let font_blank = grp.is_blank(FONT_PAGE);
        // TPAGE's page, if it is one with pixels.
        let user_page = usize::try_from(t.page).ok().filter(|&p| p < PAGES);
        let user_blank = user_page.is_some_and(|p| grp.is_blank(p));
        let user_repeat = user_page.is_some_and(|p| grp.sample[p] == 1);
        let mut last_color = (
            0,
            SDL_FColor {
                r: 0.,
                g: 0.,
                b: 0.,
                a: 0.,
            },
        );
        // A clear TCOLOR leaves only the cursor.
        let rows = if is_clear(t.tint) { 0 } else { t.height };
        for cy in 0..rows {
            let row = &cells[(cy * t.width) as usize..][..t.width as usize];
            let y0 = f64::from(cy) * cs;
            for (cx, cell) in row.iter().enumerate() {
                let inverted = t.may_invert && t.inverts && cell.attr & text::attr::INVERT != 0;
                if is_clear(cell.color) || (cell.code == 0 && !inverted) {
                    continue;
                }
                let x0 = cx as f64 * cs;
                // The texture with the character's image, and its place there.
                let (texture, gx, gy, wrap) = if inverted {
                    let (gx, gy) = self.inverted_glyph(t, cell.code, input)?;
                    (self.inverted, gx as i32, gy as i32, false)
                } else if USER_CHARS.contains(&cell.code) {
                    let i = i32::from(cell.code - USER_CHARS.start());
                    let (ox, oy) = t.page_origin;
                    let side = ft as i32;
                    let gx = ox + i % 64 * side;
                    let gy = oy + i / 64 * side;
                    match user_page {
                        // GRP-1, white all over.
                        None if t.page < 0 => (null_mut(), 0, 0, false),
                        None => continue,
                        Some(_) if user_blank => continue,
                        Some(p) => {
                            let on = |at: i32| at >= 0 && at + side <= GRP_SIZE;
                            if !user_repeat && !(on(gx) && on(gy)) {
                                return Err(Reason::OffPage);
                            }
                            (self.page(grp, p, None)?, gx, gy, user_repeat)
                        }
                    }
                } else {
                    let Some(size) = size else { continue };
                    match input.font.origin(cell.code, size) {
                        Some(_) if font_blank => continue,
                        Some((gx, gy)) => (
                            self.page(grp, FONT_PAGE, None)?,
                            gx as i32,
                            gy as i32,
                            false,
                        ),
                        None => {
                            let (gx, gy) = self.atlas_glyph(input.font, cell.code, size)?;
                            (self.atlas, gx as i32, gy as i32, false)
                        }
                    }
                };
                self.batch(Batch {
                    texture,
                    blend,
                    wrap,
                });
                if cell.color != last_color.0 {
                    last_color = (cell.color, fcolor2(cell.color, t.tint));
                }
                let glyph = &corners[usize::from(cell.attr & 0xF)];
                let (gx, gy) = (f64::from(gx), f64::from(gy));
                let at = |x: f64, y: f64| {
                    let (x, y) = m.apply(x, y);
                    (x, y + on.down)
                };
                // The atlas of inverted cells is smaller than the page size that
                // quad() counts in.
                let k = if inverted {
                    f64::from(GRP_SIZE) / f64::from(INVERTED_SIZE)
                } else {
                    1.0
                };
                let uv = |i: usize| ((gx + glyph[i].0) * k, (gy + glyph[i].1) * k);
                self.quad(
                    [
                        at(x0, y0),
                        at(x0 + cs, y0),
                        at(x0 + cs, y0 + cs),
                        at(x0, y0 + cs),
                    ],
                    [uv(0), uv(1), uv(2), uv(3)],
                    last_color.1,
                );
            }
        }
        if let Some(bar) = &t.cursor {
            // The bar's color is written unchanged, over anything there.
            self.batch(Batch {
                texture: null_mut(),
                blend: SDL_BLENDMODE_NONE,
                wrap: false,
            });
            let at = |x: i32, y: i32| {
                let (x, y) = m.apply(f64::from(x), f64::from(y));
                (x, y + on.down)
            };
            let (x0, y0, y1) = (bar.part.0, bar.part.1, bar.part.3);
            let x1 = x0 + bar.width as i32;
            let corners = [at(x0, y0), at(x1, y0), at(x1, y1), at(x0, y1)];
            self.quad(corners, [(0.0, 0.0); 4], fcolor(bar.color));
        }
        Ok(())
    }

    /// The place of an inverted cell's character on its atlas.
    fn inverted_glyph(
        &mut self,
        t: &TextItem,
        code: u16,
        input: &RasterInput,
    ) -> Result<(u32, u32), Reason> {
        if t.font_type > ATLAS_CELL {
            return Err(Reason::Inverted);
        }
        let grp = input.grp;
        let user = usize::try_from(t.page).ok().filter(|&p| p < PAGES);
        let from = [
            grp.changes(FONT_PAGE),
            user.map_or(0, |page| grp.changes(page)),
        ];
        let key = InvertedGlyph {
            code,
            font_type: t.font_type,
            page: t.page,
            origin: t.page_origin,
        };
        if self.inverted.is_null() {
            self.inverted =
                self.make_texture(SDL_TEXTUREACCESS_STATIC, INVERTED_SIZE, INVERTED_SIZE);
            if self.inverted.is_null() {
                return Err(Reason::Refused);
            }
            // SAFETY: the texture was just made, so it is valid.
            unsafe { SDL_SetTextureScaleMode(self.inverted, SDL_SCALEMODE_NEAREST) };
        }
        if self.inverted_from != from {
            self.inverted_from = from;
            self.inverted_at.clear();
        }
        if let Some(&at) = self.inverted_at.get(&key) {
            return Ok(at);
        }
        let across = INVERTED_SIZE as u32 / ATLAS_CELL;
        let n = self.inverted_at.len() as u32;
        if n >= across * across {
            // Next frame it starts again, unless a frame shows all of these.
            self.inverted_from = [u64::MAX; 2];
            return Err(Reason::Inverted);
        }
        let at = (n % across * ATLAS_CELL, n / across * ATLAS_CELL);
        let ft = t.font_type;
        let mut pixels = [0_u32; (ATLAS_CELL * ATLAS_CELL) as usize];
        t.inverted_glyph(input.font, grp, code, &mut pixels[..(ft * ft) as usize]);
        let rect = SDL_Rect {
            x: at.0 as i32,
            y: at.1 as i32,
            w: ft as i32,
            h: ft as i32,
        };
        // SAFETY: `pixels` holds the rectangle at this pitch. SDL runs what is
        // queued first, if that used the texture.
        unsafe { SDL_UpdateTexture(self.inverted, &rect, pixels.as_ptr().cast(), ft as i32 * 4) };
        self.inverted_at.insert(key, at);
        Ok(at)
    }

    /// Draws a layer's elements on the current target.
    fn items(
        &mut self,
        scene: &Scene,
        pass: &LayerPass,
        input: &RasterInput,
    ) -> Result<(), Reason> {
        let clip = pass.clip.map(|c| SDL_Rect {
            x: c.x0,
            y: c.y0,
            w: c.x1 - c.x0 + 1,
            h: c.y1 - c.y0 + 1,
        });
        if clip.is_some_and(|c| c.w <= 0 || c.h <= 0) {
            return Ok(());
        }
        let set_clip = |renderer| {
            // SAFETY: the renderer outlives `self`; the rectangle is copied.
            unsafe { SDL_SetRenderClipRect(renderer, clip.as_ref().map_or(null(), |c| c)) };
        };
        set_clip(self.renderer);
        match &pass.projection {
            None => {
                for item in scene.items(pass) {
                    match item {
                        Item::Sprite(s) => self.sprite(s, input.grp, None)?,
                        Item::Text(t) => self.text(t, input.cells[t.screen as usize], input)?,
                    }
                }
            }
            Some(p) => {
                let back = match pass.compose {
                    Compose::Direct => self.frame,
                    _ => self.layer,
                };
                let through = (&p.matrix, scene.sample);
                let mut flat_drawn = false;
                for item in scene.items(pass) {
                    match item {
                        Item::Sprite(s) => {
                            if flat_drawn {
                                self.target(back);
                                set_clip(self.renderer);
                                self.end_flat(p, scene.sample);
                                flat_drawn = false;
                            }
                            self.sprite(s, input.grp, Some(through))?;
                        }
                        Item::Text(t) => {
                            if !flat_drawn {
                                self.begin_flat(p)?;
                                flat_drawn = true;
                            }
                            self.on_flat(p, t, input)?;
                        }
                    }
                }
                if flat_drawn {
                    self.target(back);
                    set_clip(self.renderer);
                    self.end_flat(p, scene.sample);
                }
            }
        }
        self.flush();
        // SAFETY: as above.
        unsafe { SDL_SetRenderClipRect(self.renderer, null()) };
        Ok(())
    }

    /// Switches to the target that text screens on a 4x4 layer are drawn on,
    /// and clears it.
    fn begin_flat(&mut self, p: &Projection) -> Result<(), Reason> {
        let (w, h) = p.flat_size;
        let (held_w, held_h) = self.flat_size;
        if w > held_w || h > held_h {
            let size = (w.max(held_w), h.max(held_h));
            self.flush();
            // SAFETY: the renderer outlives `self`. The old texture belongs to the
            // renderer, and SDL runs the queued draws that used the texture before
            // destroying it.
            unsafe {
                if !self.flat.is_null() {
                    SDL_DestroyTexture(self.flat);
                }
                self.flat =
                    self.make_texture(SDL_TEXTUREACCESS_TARGET, size.0 as i32, size.1 as i32);
                if self.flat.is_null() {
                    self.flat_size = (0, 0);
                    return Err(Reason::Refused);
                }
                SDL_SetTextureScaleMode(self.flat, SDL_SCALEMODE_NEAREST);
            }
            self.flat_size = size;
        }
        if self.flat.is_null() {
            // Nothing can show, because nothing is needed from it, but there
            // must still be somewhere to draw.
            self.flush();
            return Ok(());
        }
        self.target(self.flat);
        // SAFETY: the renderer outlives `self`.
        unsafe { SDL_SetRenderClipRect(self.renderer, null()) };
        self.clear(0);
        Ok(())
    }

    /// Draws a text screen on the target [`Gpu::begin_flat`] prepared. Its own
    /// matrix applies there.
    fn on_flat(&mut self, p: &Projection, t: &TextItem, input: &RasterInput) -> Result<(), Reason> {
        if p.flat_size.0 == 0 || p.flat_size.1 == 0 {
            return Ok(());
        }
        let frame = self.size;
        self.size = p.flat_size;
        let result = self.text(t, input.cells[t.screen as usize], input);
        self.flush();
        self.size = frame;
        result
    }

    /// Draws what is on the flat target onto the current target, through the 4x4
    /// matrix.
    fn end_flat(&mut self, p: &Projection, sample: u32) {
        let (w, h) = (f64::from(p.flat_size.0), f64::from(p.flat_size.1));
        if w == 0.0 || h == 0.0 || self.flat.is_null() {
            return;
        }
        let place = Affine {
            tx: f64::from(p.flat_origin.0),
            ty: f64::from(p.flat_origin.1),
            ..Affine::IDENTITY
        };
        let Some(plane) = Plane::new(&p.matrix, sample, &place, self.size) else {
            return;
        };
        self.batch(Batch {
            texture: self.flat,
            blend: SDL_BLENDMODE_BLEND_PREMULTIPLIED,
            wrap: false,
        });
        let (tw, th) = (f64::from(self.flat_size.0), f64::from(self.flat_size.1));
        self.triangles(&plane, (w, h), |x, y| (x / tw, y / th), WHITE);
        self.flush();
    }

    /// Draws a grid of triangles through `plane`. `uv` maps the element's points
    /// to the texture, which is 1 long in each direction.
    fn triangles(
        &mut self,
        plane: &Plane,
        size: (f64, f64),
        uv: impl Fn(f64, f64) -> (f64, f64),
        color: SDL_FColor,
    ) {
        let vertex = |c: Corner| {
            let (u, v) = uv(c.point.0, c.point.1);
            SDL_Vertex {
                position: SDL_FPoint {
                    x: c.at.0,
                    y: c.at.1,
                },
                color,
                tex_coord: SDL_FPoint {
                    x: u as f32,
                    y: v as f32,
                },
            }
        };
        let tolerance = self.grid_tolerance;
        plane.triangles(size, tolerance, |[a, b, c]| {
            self.verts
                .extend_from_slice(&[vertex(a), vertex(b), vertex(c)]);
            if self.verts.len() >= MOST_VERTICES {
                self.flush();
            }
        });
    }

    /// Clears the current target.
    fn clear(&mut self, color: u32) {
        let ch = |shift: u32| (color >> shift & 0xFF) as u8;
        // SAFETY: the renderer outlives `self`.
        unsafe {
            SDL_SetRenderDrawColor(self.renderer, ch(16), ch(8), ch(0), ch(24));
            SDL_RenderClear(self.renderer);
        }
    }

    /// Covers the whole frame with this texture (or a plain color) in this color.
    fn cover(&mut self, texture: *mut SDL_Texture, blend: SDL_BlendMode, color: SDL_FColor) {
        let (w, h) = (f64::from(self.size.0), f64::from(self.size.1));
        self.batch(Batch {
            texture,
            blend,
            wrap: false,
        });
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
        let uv = corners.map(|(x, y)| (x / w * f64::from(PAGE_SIZE), y / h * f64::from(PAGE_SIZE)));
        self.quad(corners, uv, color);
        self.flush();
    }

    /// Frees everything made at the frame's size.
    fn drop_frame_targets(&mut self) {
        let [half0, half1] = self.half;
        let targets = [self.frame, self.layer, self.spare, half0, half1];
        // SAFETY: the renderer outlives `self`; these belong to it and are not
        // in use between frames.
        unsafe {
            for texture in targets
                .into_iter()
                .chain([self.overlay, self.flat, self.from_cpu])
            {
                if !texture.is_null() {
                    SDL_DestroyTexture(texture);
                }
            }
        }
        (self.frame, self.layer, self.spare) = (null_mut(), null_mut(), null_mut());
        self.half = [null_mut(); 2];
        self.flat = null_mut();
        self.flat_size = (0, 0);
        self.from_cpu = null_mut();
        self.cpu = None;
        self.overlay = null_mut();
        self.overlay_holds.clear();
        self.size = (0, 0);
    }

    fn ready(&mut self, (w, h): (u32, u32)) -> Result<(), Reason> {
        if self.size == (w, h) && !self.frame.is_null() {
            return Ok(());
        }
        self.scale = None;
        self.drop_frame_targets();
        self.frame = self.make_texture(SDL_TEXTUREACCESS_TARGET, w as i32, h as i32);
        self.layer = self.make_texture(SDL_TEXTUREACCESS_TARGET, w as i32, h as i32);
        self.spare = self.make_texture(SDL_TEXTUREACCESS_TARGET, w as i32, h as i32);
        if self.frame.is_null() || self.layer.is_null() || self.spare.is_null() {
            // With only some of them made, the next frame of this size would draw
            // on the window.
            self.drop_frame_targets();
            return Err(Reason::Refused);
        }
        // SAFETY: the textures were just made, so they are valid.
        unsafe {
            for texture in [self.frame, self.layer, self.spare] {
                SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_NONE);
                SDL_SetTextureScaleMode(texture, SDL_SCALEMODE_NEAREST);
            }
        }
        self.size = (w, h);
        Ok(())
    }

    /// The reason a scene needs the CPU, as far as a look at the scene shows.
    fn refuses(&self, scene: &Scene, frame: (u32, u32)) -> Option<Reason> {
        for pass in &scene.passes {
            match pass.filter {
                FilterOp::None | FilterOp::Mosaic(_) | FilterOp::Blur(_) => {}
                FilterOp::Raster {
                    vertical,
                    repeat,
                    ref rows,
                } => {
                    let rows = &scene.raster_rows[rows.clone()];
                    let raster = RasterStrips {
                        rows,
                        vertical,
                        repeat,
                        size: frame,
                    };
                    if raster.quads(|_, _| {}) > MOST_RASTER_QUADS {
                        return Some(Reason::Raster);
                    }
                }
                FilterOp::Color { .. } => {}
            }
        }
        None
    }

    fn scene(&mut self, scene: &Scene, input: &RasterInput) -> Result<(), Reason> {
        // SAFETY: the renderer outlives `self`.
        unsafe {
            SDL_SetRenderTextureAddressMode(
                self.renderer,
                SDL_TEXTURE_ADDRESS_CLAMP,
                SDL_TEXTURE_ADDRESS_CLAMP,
            )
        };
        self.target(self.frame);
        self.clear(scene.back);
        // The last direct layer the CPU has to filter, and all behind it.
        let first = match self.color_filter {
            Some(_) => 0,
            None => (scene.passes.iter())
                .rposition(|p| p.compose == Compose::Direct && has_color(&p.filter))
                .map_or(0, |last| last + 1),
        };
        if first > 0 {
            self.frame_from_cpu(scene, input, first)?;
        }
        for pass in &scene.passes[first..] {
            if self.color_filter.is_none() && has_color(&pass.filter) {
                self.layer_from_cpu(scene, input, pass)?;
                continue;
            }
            if pass.compose == Compose::Direct {
                self.items(scene, pass, input)?;
                self.filter(scene, pass)?;
                if pass.opaque_after_filter {
                    self.make_opaque();
                }
                continue;
            }
            self.target(self.layer);
            self.clear(0);
            self.items(scene, pass, input)?;
            self.filter(scene, pass)?;
            self.compose_layer(self.layer, scene, pass)?;
        }
        if !is_clear(scene.fade) || scene.dimmed {
            self.cover(
                null_mut(),
                self.fade_blend,
                fade_color(scene.fade, scene.dimmed),
            );
        }
        if scene.opaque_end {
            self.make_opaque();
        }
        self.flush();
        Ok(())
    }

    /// Puts a layer on the frame, by its compose mode and color.
    fn compose_layer(
        &mut self,
        layer: *mut SDL_Texture,
        scene: &Scene,
        pass: &LayerPass,
    ) -> Result<(), Reason> {
        self.target(self.frame);
        let blend = match pass.compose {
            Compose::Add => SDL_BLENDMODE_ADD_PREMULTIPLIED,
            Compose::Multiply => SDL_BLENDMODE_MUL,
            Compose::Screen => self.screen,
            _ => SDL_BLENDMODE_BLEND_PREMULTIPLIED,
        };
        let c = fcolor(pass.color);
        let color = SDL_FColor {
            r: c.r * c.a,
            g: c.g * c.a,
            b: c.b * c.a,
            a: c.a,
        };
        // SAFETY: the texture belongs to the renderer.
        if !unsafe { SDL_SetTextureBlendMode(layer, blend) } {
            return Err(Reason::Refused);
        }
        self.cover(layer, blend, color);
        // These two make the whole frame opaque, the same as the CPU's
        // compose does.
        if matches!(pass.compose, Compose::Multiply | Compose::Screen) && !scene.opaque_frame {
            self.make_opaque();
        }
        Ok(())
    }

    /// Prepares the CPU's rasterizer, and the texture that its drawing is sent on.
    fn cpu_ready(&mut self) -> Result<(), Reason> {
        let (w, h) = self.size;
        if self.cpu.is_none() {
            self.cpu = Some(CpuRasterizer::new(w, h));
        }
        if self.from_cpu.is_null() {
            self.from_cpu = self.make_texture(SDL_TEXTUREACCESS_STATIC, w as i32, h as i32);
            if self.from_cpu.is_null() {
                return Err(Reason::Refused);
            }
            // SAFETY: the texture was just made, so it is valid.
            unsafe { SDL_SetTextureScaleMode(self.from_cpu, SDL_SCALEMODE_NEAREST) };
        }
        Ok(())
    }

    /// Sends what the CPU drew.
    fn send_from_cpu(&mut self, frame: &Framebuffer) {
        let start = Instant::now();
        let bytes = frame.pixels().len() * 4;
        // SAFETY: the texture is at the frame's size: ready() drops it when the
        // frame's size changes. SDL first runs the queued draws, if they used it.
        unsafe {
            SDL_UpdateTexture(
                self.from_cpu,
                null(),
                frame.pixels().as_ptr().cast(),
                frame.width() as i32 * 4,
            )
        };
        self.stats.pages += start.elapsed();
        self.stats.page_bytes += bytes as u64;
        crate::bench::uploaded(bytes);
    }

    /// Starts the frame with the first `count` passes, drawn on the CPU.
    fn frame_from_cpu(
        &mut self,
        scene: &Scene,
        input: &RasterInput,
        count: usize,
    ) -> Result<(), Reason> {
        self.cpu_ready()?;
        let mut cpu = self.cpu.take().ok_or(Reason::Refused)?;
        self.send_from_cpu(cpu.draw_first(scene, input, count));
        self.cpu = Some(cpu);
        self.cover(self.from_cpu, SDL_BLENDMODE_NONE, WHITE);
        Ok(())
    }

    /// A pass with a color filter, drawn on the CPU and put on the frame.
    fn layer_from_cpu(
        &mut self,
        scene: &Scene,
        input: &RasterInput,
        pass: &LayerPass,
    ) -> Result<(), Reason> {
        self.cpu_ready()?;
        let mut cpu = self.cpu.take().ok_or(Reason::Refused)?;
        self.send_from_cpu(cpu.draw_layer(scene, input, pass));
        self.cpu = Some(cpu);
        self.compose_layer(self.from_cpu, scene, pass)
    }

    /// Applies a layer's filter on the current target: the frame for a direct
    /// layer, and the layer target otherwise.
    fn filter(&mut self, scene: &Scene, pass: &LayerPass) -> Result<(), Reason> {
        let direct = pass.compose == Compose::Direct;
        let from = if direct { self.frame } else { self.layer };
        match pass.filter {
            // Amount 0 leaves the layer unchanged, not halved.
            FilterOp::None | FilterOp::Blur(0) => Ok(()),
            FilterOp::Raster {
                vertical,
                repeat,
                ref rows,
            } => {
                let raster = RasterStrips {
                    rows: &scene.raster_rows[rows.clone()],
                    vertical,
                    repeat,
                    size: self.size,
                };
                self.raster(from, &raster);
                Ok(())
            }
            FilterOp::Mosaic(size) => {
                let (w, h) = self.size;
                match filter::mosaic_grid(w, h, size, scene.sample) {
                    Some(grid) => self.mosaic(from, grid),
                    None => Ok(()),
                }
            }
            // A direct layer is on the frame, which may be opaque.
            FilterOp::Blur(amount) => {
                let opaque = direct && scene.opaque_frame;
                self.blur(from, &filter::blur_kernel(amount), opaque)
            }
            FilterOp::Color {
                hue,
                saturation,
                value,
            } => {
                self.color_filter(pass, hue, saturation, value);
                Ok(())
            }
        }
    }

    /// LFILTER's raster deformation: draws the strips onto a clear target,
    /// which then replaces the texture they read.
    fn raster(&mut self, from: *mut SDL_Texture, raster: &RasterStrips) {
        if raster.rows.is_empty() {
            return;
        }
        self.scale_mode(from, SDL_SCALEMODE_NEAREST);
        self.target(self.spare);
        self.clear(0);
        self.batch(Batch {
            texture: from,
            blend: SDL_BLENDMODE_NONE,
            wrap: false,
        });
        let mut verts = std::mem::take(&mut self.verts);
        raster.quads(|to, sample| {
            let vertex = |x: usize, y: usize| SDL_Vertex {
                position: SDL_FPoint { x: to[x], y: to[y] },
                color: WHITE,
                tex_coord: SDL_FPoint {
                    x: sample[x],
                    y: sample[y],
                },
            };
            let (a, b, c, d) = (vertex(0, 1), vertex(2, 1), vertex(2, 3), vertex(0, 3));
            verts.extend_from_slice(&[a, b, c, a, c, d]);
        });
        self.verts = verts;
        self.flush();
        let spare = self.spare;
        self.spare = from;
        match from == self.frame {
            true => self.frame = spare,
            false => self.layer = spare,
        }
        self.scale = None;
        self.target(spare);
    }

    /// Makes the current target opaque, leaving its colors.
    fn make_opaque(&mut self) {
        self.cover(null_mut(), self.set_alpha, WHITE);
    }

    /// Makes the half-size targets if they are not there yet.
    fn half_targets(&mut self) -> Result<(), Reason> {
        if !self.half[1].is_null() {
            return Ok(());
        }
        let (w, h) = (self.size.0 / 2, self.size.1 / 2);
        for i in 0..2 {
            if !self.half[i].is_null() {
                continue;
            }
            let texture = self.make_texture(SDL_TEXTUREACCESS_TARGET, w as i32, h as i32);
            if texture.is_null() {
                return Err(Reason::Refused);
            }
            self.half[i] = texture;
            // SAFETY: the texture was just made, so it is valid, and the
            // renderer outlives `self`.
            let takes = unsafe {
                SDL_SetTextureScaleMode(texture, SDL_SCALEMODE_NEAREST);
                SDL_SetTextureBlendMode(texture, self.add_all)
                    && SDL_SetRenderDrawBlendMode(self.renderer, self.scale_down)
            };
            if !takes {
                return Err(Reason::Refused);
            }
        }
        Ok(())
    }

    /// Fills a rectangle of the current target, `to` as left, top, right,
    /// bottom, with a rectangle of a texture, `from` in the same order with
    /// the texture 1 long in each direction, or with the color alone.
    fn paint(
        &mut self,
        texture: *mut SDL_Texture,
        blend: SDL_BlendMode,
        color: SDL_FColor,
        to: [f32; 4],
        from: [f32; 4],
    ) {
        self.batch(Batch {
            texture,
            blend,
            wrap: false,
        });
        let vertex = |x: usize, y: usize| SDL_Vertex {
            position: SDL_FPoint { x: to[x], y: to[y] },
            color,
            tex_coord: SDL_FPoint {
                x: from[x],
                y: from[y],
            },
        };
        let (a, b, c, d) = (vertex(0, 1), vertex(2, 1), vertex(2, 3), vertex(0, 3));
        self.verts.extend_from_slice(&[a, b, c, a, c, d]);
        self.flush();
    }

    fn scale_mode(&mut self, texture: *mut SDL_Texture, mode: SDL_ScaleMode) {
        // SAFETY: the texture belongs to the renderer, and each draw takes
        // its scale mode when it is queued.
        unsafe { SDL_SetTextureScaleMode(texture, mode) };
        // If it was the frame, the frame's mode must be set again when shown.
        self.scale = None;
    }

    /// The size of the half-size targets, as floats.
    fn half_size(&self) -> (f32, f32) {
        ((self.size.0 / 2) as f32, (self.size.1 / 2) as f32)
    }

    /// LFILTER's mosaic, with [`filter`] deciding the rest. The frame is drawn
    /// with smoothing into a part of a half-size target. The bottom of that
    /// part is at the bottom of the frame, because rows count from there. The
    /// part is then drawn back without smoothing.
    fn mosaic(&mut self, from: *mut SDL_Texture, grid: MosaicGrid) -> Result<(), Reason> {
        self.half_targets()?;
        let small = self.half[0];
        let (q, qy) = (grid.q as f32, grid.qy as f32);
        let (across, down) = (grid.across as f32, grid.down as f32);
        self.target(small);
        self.scale_mode(from, SDL_SCALEMODE_LINEAR);
        // The area past the frame, where the part has a whole number of
        // pixels that the frame does not fill, reads the frame's edge.
        let top = down - qy;
        self.paint(
            from,
            SDL_BLENDMODE_NONE,
            WHITE,
            [0.0, 0.0, across, down],
            [0.0, -top / qy, across / q, 1.0],
        );
        self.scale_mode(from, SDL_SCALEMODE_NEAREST);
        self.target(from);
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let (hw, hh) = self.half_size();
        self.paint(
            small,
            SDL_BLENDMODE_NONE,
            WHITE,
            [0.0, 0.0, w, h],
            [0.0, (top - ROW_BIAS) / hh, q / hw, (down - ROW_BIAS) / hh],
        );
        self.target(from);
        Ok(())
    }

    /// LFILTER's blur with no shader. On the CPU and on SmileBASIC 4, the weighted
    /// sum of up to nine taps is rounded once per pass. Here every draw rounds to
    /// 8 bits. To keep those errors from adding up, the taps are not added. Each
    /// tap mixes into what is there by its share of all taps so far, the outermost
    /// first. So a run of one color stays exact however many draws there are, and
    /// later draws shrink the errors of earlier ones. The sum of the weights, which
    /// is less than 1 when the kernel is cut off, comes last, once. Two adjacent
    /// taps are one draw, by smoothing between them.
    fn blur(
        &mut self,
        from: *mut SDL_Texture,
        kernel: &BlurKernel,
        opaque: bool,
    ) -> Result<(), Reason> {
        self.half_targets()?;
        let [first, second] = self.half;
        let (hw, hh) = self.half_size();
        self.target(first);
        self.scale_mode(from, SDL_SCALEMODE_LINEAR);
        let (whole, all) = ([0.0, 0.0, hw, hh], [0.0, 0.0, 1.0, 1.0]);
        self.paint(from, SDL_BLENDMODE_NONE, WHITE, whole, all);
        self.scale_mode(from, SDL_SCALEMODE_NEAREST);
        self.scale_mode(first, SDL_SCALEMODE_LINEAR);
        self.scale_mode(second, SDL_SCALEMODE_LINEAR);
        self.blur_pass(first, second, (1.0 / hw, 0.0), kernel, opaque);
        self.blur_pass(second, first, (0.0, 1.0 / hh), kernel, opaque);
        self.scale_mode(first, SDL_SCALEMODE_NEAREST);
        self.scale_mode(second, SDL_SCALEMODE_NEAREST);
        self.target(from);
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let (up, down) = (-ROW_BIAS / hh, 1.0 - ROW_BIAS / hh);
        self.paint(
            first,
            SDL_BLENDMODE_NONE,
            WHITE,
            [0.0, 0.0, w, h],
            [0.0, up, 1.0, down],
        );
        self.target(from);
        Ok(())
    }

    /// One pass of [`Gpu::blur`], with taps `step` apart on the texture.
    /// If the texture is all opaque, its alpha has no effect on the mixing,
    /// and each tap takes one draw. Otherwise each tap takes two: one to
    /// scale down what is there and one to add the tap.
    fn blur_pass(
        &mut self,
        from: *mut SDL_Texture,
        to: *mut SDL_Texture,
        step: (f32, f32),
        kernel: &BlurKernel,
        opaque: bool,
    ) {
        let (hw, hh) = self.half_size();
        let whole = [0.0, 0.0, hw, hh];
        self.target(to);
        let mut done = 0;
        for (at, weight) in blur_draws(kernel).into_iter().flatten() {
            let tap = [
                at * step.0,
                at * step.1,
                1.0 + at * step.0,
                1.0 + at * step.1,
            ];
            done += weight;
            let part = weight as f32 / done as f32;
            if done == weight {
                self.paint(from, SDL_BLENDMODE_NONE, WHITE, whole, tap);
            } else if opaque {
                let color = SDL_FColor { a: part, ..WHITE };
                self.paint(from, SDL_BLENDMODE_BLEND, color, whole, tap);
            } else {
                let down = SDL_FColor {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: part,
                };
                self.paint(null_mut(), self.scale_down, down, whole, whole);
                let color = SDL_FColor {
                    r: part,
                    g: part,
                    b: part,
                    a: part,
                };
                self.paint(from, self.add_all, color, whole, tap);
            }
        }
        if kernel.total < 1 << 16 {
            // What shows through falls together with the light. Black
            // drawn over the result, at the alpha the weights fall short
            // by, lowers both.
            let short = SDL_FColor {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0 - kernel.total as f32 / 65536.0,
            };
            self.paint(
                null_mut(),
                SDL_BLENDMODE_BLEND_PREMULTIPLIED,
                short,
                whole,
                whole,
            );
        }
    }

    /// The color filter, with the shader.
    fn color_filter(&mut self, pass: &LayerPass, hue: f64, saturation: f64, value: f64) {
        let Some(state) = self.color_filter.as_ref().map(|c| c.state) else {
            return;
        };
        // Left at zero it changes nothing, as on the CPU.
        if hue.rem_euclid(360.0) == 0.0 && saturation == 0.0 && value == 0.0 {
            return;
        }
        let direct = pass.compose == Compose::Direct;
        let from = if direct { self.frame } else { self.layer };
        let keep_clear = pass.compose == Compose::Normal;
        let shift: [f32; 4] = [
            (hue / 360.0) as f32,
            (saturation / 255.0) as f32,
            (value / 255.0) as f32,
            f32::from(u8::from(keep_clear)),
        ];
        self.target(self.spare);
        let white = fcolor(0xFFFF_FFFF);
        // SAFETY: the state and textures belong to this renderer. The uniforms
        // are read when SDL's queue runs, so it runs before they can change.
        unsafe {
            SDL_SetGPURenderStateFragmentUniforms(
                state,
                0,
                shift.as_ptr().cast(),
                size_of_val(&shift) as u32,
            );
            SDL_SetGPURenderState(self.renderer, state);
            self.cover(from, SDL_BLENDMODE_NONE, white);
            SDL_SetGPURenderState(self.renderer, null_mut());
            SDL_FlushRenderer(self.renderer);
        }
        let spare = self.spare;
        self.spare = from;
        match direct {
            true => self.frame = spare,
            false => self.layer = spare,
        }
        self.scale = None;
        self.target(if direct { self.frame } else { self.layer });
    }

    /// Goes back to drawing on the window, as the frontend expects.
    fn done(&mut self) {
        self.verts.clear();
        self.target(null_mut());
        // SAFETY: the renderer outlives `self`.
        unsafe {
            SDL_SetRenderClipRect(self.renderer, null());
            SDL_SetRenderDrawBlendMode(self.renderer, SDL_BLENDMODE_NONE);
            SDL_SetRenderTextureAddressMode(
                self.renderer,
                SDL_TEXTURE_ADDRESS_AUTO,
                SDL_TEXTURE_ADDRESS_AUTO,
            );
        }
    }

    /// Reads the frame as the GPU has it, or returns None when it cannot be read.
    fn read_frame(&mut self, rect: Option<SDL_Rect>) -> Option<*mut SDL_Surface> {
        self.target(self.frame);
        // SAFETY: the renderer outlives `self`.
        let read =
            unsafe { SDL_RenderReadPixels(self.renderer, rect.as_ref().map_or(null(), |r| r)) };
        self.target(null_mut());
        (!read.is_null()).then_some(read)
    }
}

impl SceneBackend for Gpu {
    fn draw(&mut self, scene: &Scene, input: &RasterInput, frame: (u32, u32)) -> bool {
        self.failed = false;
        self.out_of_reach = false;
        if let Some(reason) = self.refuses(scene, frame) {
            self.leave(reason);
            return false;
        }
        if let Err(reason) = self.ready(frame) {
            self.leave(reason);
            return false;
        }
        let start = Instant::now();
        let pages_before = self.stats.pages;
        let result = self.scene(scene, input);
        self.done();
        let refused = std::mem::take(&mut self.failed);
        let result = result.and(if refused {
            Err(Reason::Refused)
        } else {
            Ok(())
        });
        let result = result.and(match self.out_of_reach {
            true => Err(Reason::OutOfReach),
            false => Ok(()),
        });
        if let Err(reason) = result {
            self.leave(reason);
            return false;
        }
        self.refused_in_a_row = 0;
        self.stats.build += start
            .elapsed()
            .saturating_sub(self.stats.pages - pages_before);
        let start = Instant::now();
        // SAFETY: the renderer outlives `self`. With no window, a present
        // only hands the work to the GPU.
        unsafe {
            SDL_FlushRenderer(self.renderer);
            self.queued = 0;
            if self.alone {
                SDL_RenderPresent(self.renderer);
            }
        }
        self.stats.flush += start.elapsed();
        self.stats.drawn += 1;
        if self.sync {
            let start = Instant::now();
            let pixel = SDL_Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            };
            if let Some(read) = self.read_frame(Some(pixel)) {
                // SAFETY: the surface is ours, from the read.
                unsafe { SDL_DestroySurface(read) };
            }
            self.stats.wait += start.elapsed();
        }
        true
    }

    fn overlay(&mut self, frame: Option<&Framebuffer>) -> bool {
        let Some(frame) = frame else {
            return true;
        };
        if self.overlay.is_null() {
            self.overlay = self.make_texture(
                SDL_TEXTUREACCESS_STATIC,
                frame.width() as i32,
                frame.height() as i32,
            );
            if self.overlay.is_null() {
                self.leave(Reason::Refused);
                return false;
            }
            // SAFETY: the texture was just made, so it is valid.
            unsafe { SDL_SetTextureScaleMode(self.overlay, SDL_SCALEMODE_NEAREST) };
        }
        if self.overlay_holds != frame.pixels() {
            self.overlay_holds.clear();
            self.overlay_holds.extend_from_slice(frame.pixels());
            let pixels = frame.pixels().as_ptr().cast();
            let pitch = frame.width() as i32 * 4;
            // SAFETY: the texture was made at the current size of the frame:
            // ready() destroys it when the frame's size changes.
            unsafe { SDL_UpdateTexture(self.overlay, null(), pixels, pitch) };
            crate::bench::uploaded(frame.pixels().len() * 4);
        }
        self.target(self.frame);
        self.cover(self.overlay, SDL_BLENDMODE_BLEND_PREMULTIPLIED, WHITE);
        self.done();
        if std::mem::take(&mut self.failed) {
            self.leave(Reason::Refused);
            return false;
        }
        true
    }

    fn compares(&self) -> bool {
        self.check_every
            .is_some_and(|n| self.stats.drawn.is_multiple_of(n))
    }

    fn compare(&mut self, cpu: &Framebuffer) {
        let Some(read) = self.read_frame(None) else {
            eprintln!("SB_GPU: could not read the frame back");
            return;
        };
        // SAFETY: the surface is ours, from the read; it is converted to the
        // CPU's own layout, locked, and read within its pitch and size.
        unsafe {
            let shot = SDL_ConvertSurface(read, SDL_PIXELFORMAT_ARGB8888);
            SDL_DestroySurface(read);
            if shot.is_null() || !SDL_LockSurface(shot) {
                eprintln!("SB_GPU: could not convert the frame read back");
                return;
            }
            let (w, h, pitch) = (
                (*shot).w as usize,
                (*shot).h as usize,
                (*shot).pitch as usize,
            );
            let bytes = (*shot).pixels.cast::<u8>();
            let number = self.stats.drawn;
            let row = |y: usize| std::slice::from_raw_parts(bytes.add(y * pitch).cast::<u32>(), w);
            let mut more = 0;
            let mut first = None;
            let c = &mut self.compared;
            c.frames += 1;
            let before = (c.pixels, c.by_diff[0]);
            let mut dumped = c.dumped;
            if (w, h) == (cpu.width() as usize, cpu.height() as usize) {
                for (y, want) in cpu.pixels().chunks(w).enumerate() {
                    for (x, (&cpu, &gpu)) in want.iter().zip(row(y)).enumerate() {
                        c.pixels += 1;
                        if cpu == gpu {
                            c.by_diff[0] += 1;
                            continue;
                        }
                        let off = |shift: u32| (cpu >> shift & 0xFF).abs_diff(gpu >> shift & 0xFF);
                        let most = off(0).max(off(8)).max(off(16));
                        c.alpha_off += u64::from(off(24) != 0);
                        c.alpha_more += u64::from(off(24) > 2);
                        c.far += u64::from(most.max(off(24)) > FAR_OFF);
                        c.by_diff[most.min(3) as usize] += 1;
                        c.largest = c.largest.max(most);
                        if most > 2 {
                            more += 1;
                            first.get_or_insert(Mismatch {
                                x: x as u32,
                                y: y as u32,
                                cpu,
                                gpu,
                            });
                        }
                    }
                }
            }
            let all_off = c.pixels - before.0 - (c.by_diff[0] - before.1);
            let dump_now = (more, all_off) > dumped;
            dumped = dumped.max((more, all_off));
            if more > c.worst.pixels {
                c.worst = Worst {
                    pixels: more,
                    frame: number,
                    first,
                };
            }
            if dump_now && let Some(path) = &self.dump {
                let gpu: Vec<u32> = (0..h).flat_map(|y| row(y).iter().copied()).collect();
                save_pam(&format!("{path}-gpu.pam"), w, h, &gpu);
                save_pam(&format!("{path}-cpu.pam"), w, h, cpu.pixels());
            }
            self.compared.dumped = dumped;
            SDL_UnlockSurface(shot);
            SDL_DestroySurface(shot);
        }
    }
}

/// Whether SDL can safely be asked for a texture of this size on `renderer`, with an
/// error message if not. SDL 3.4.18 frees its data twice in `GLES2_CreateTexture` on
/// GL_OUT_OF_MEMORY and aborts, with no chance to save anything, so GL is asked first.
pub fn texture_fits(renderer: *mut SDL_Renderer, w: u32, h: u32) -> Result<(), String> {
    match !renderer_is_gles2(renderer) || gles2_can_hold(w as i32, h as i32) {
        true => Ok(()),
        false => Err(format!("a texture of {w}x{h} was refused")),
    }
}

/// Asks GL whether it can hold a texture, on an OpenGL ES renderer.
fn gles2_can_hold(w: i32, h: i32) -> bool {
    const GL_TEXTURE_2D: u32 = 0x0DE1;
    const GL_TEXTURE_BINDING_2D: u32 = 0x8069;
    const GL_RGBA: u32 = 0x1908;
    const GL_UNSIGNED_BYTE: u32 = 0x1401;
    let _ = gl_out_of_memory();
    type TexImage = extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const u8);
    // SAFETY: as in device_name, on this thread and only on a GL driver. SDL
    // remembers which texture is bound, so the old binding is restored.
    unsafe {
        let get = |name: &std::ffi::CStr| SDL_GL_GetProcAddress(name.as_ptr());
        let (Some(get_int), Some(generate), Some(bind), Some(image), Some(delete)) = (
            get(c"glGetIntegerv"),
            get(c"glGenTextures"),
            get(c"glBindTexture"),
            get(c"glTexImage2D"),
            get(c"glDeleteTextures"),
        ) else {
            return true;
        };
        let get_int: extern "C" fn(u32, *mut i32) = std::mem::transmute(get_int);
        let generate: extern "C" fn(i32, *mut u32) = std::mem::transmute(generate);
        let bind: extern "C" fn(u32, u32) = std::mem::transmute(bind);
        let image: TexImage = std::mem::transmute(image);
        let delete: extern "C" fn(i32, *const u32) = std::mem::transmute(delete);
        let (mut bound, mut probe) = (0, 0);
        get_int(GL_TEXTURE_BINDING_2D, &mut bound);
        generate(1, &mut probe);
        bind(GL_TEXTURE_2D, probe);
        image(
            GL_TEXTURE_2D,
            0,
            GL_RGBA as i32,
            w,
            h,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            null(),
        );
        let fits = !gl_out_of_memory();
        bind(GL_TEXTURE_2D, bound as u32);
        delete(1, &probe);
        fits
    }
}

/// Clears GL's errors, and returns whether one of them was out of memory.
fn gl_out_of_memory() -> bool {
    const GL_NO_ERROR: u32 = 0;
    const GL_OUT_OF_MEMORY: u32 = 0x0505;
    // SAFETY: as in device_name, on this thread and only on a GL driver.
    unsafe {
        let Some(get) = SDL_GL_GetProcAddress(c"glGetError".as_ptr()) else {
            return false;
        };
        let get: extern "C" fn() -> u32 = std::mem::transmute(get);
        let mut out = false;
        // A lost context keeps giving errors. Only a few can occur here.
        for _ in 0..8 {
            match get() {
                GL_NO_ERROR => break,
                error => out |= error == GL_OUT_OF_MEMORY,
            }
        }
        out
    }
}

fn renderer_is_gles2(renderer: *mut SDL_Renderer) -> bool {
    // SAFETY: the renderer is valid, and the name string belongs to SDL.
    unsafe { text_of(SDL_GetRendererName(renderer)) == "opengles2" }
}

/// Whether a renderer's driver is OpenGL or OpenGL ES.
fn renderer_on_gl(renderer: *mut SDL_Renderer) -> bool {
    // SAFETY: the renderer is valid, and the name string belongs to SDL.
    let name = unsafe { text_of(SDL_GetRendererName(renderer)) };
    name.starts_with("opengl")
}

/// Whether a filter is a color filter that changes anything. On the CPU, one left
/// at zero changes nothing.
fn has_color(filter: &FilterOp) -> bool {
    matches!(filter, &FilterOp::Color { hue, saturation, value }
        if !(hue.rem_euclid(360.0) == 0.0 && saturation == 0.0 && value == 0.0))
}

/// LFILTER's raster deformation as quads, with no shader. On a run of rows (or for
/// type 4, columns) with the same entry, a source point moves steadily with the
/// pixel. So a nearest texture read between the ends of the run shows what the
/// CPU's sum gives each pixel. The frame's wrapping or its edge splits a run
/// across, where the source point crosses it.
struct RasterStrips<'a> {
    rows: &'a [[f64; 4]],
    vertical: bool,
    repeat: bool,
    size: (u32, u32),
}

impl RasterStrips<'_> {
    /// Passes each quad to `quad`, as left, top, right, bottom on the target and
    /// in the source, with the texture 1 long in each direction. Returns the
    /// number of quads.
    fn quads(&self, mut quad: impl FnMut([f32; 4], [f32; 4])) -> usize {
        let n = self.rows.len();
        if n == 0 {
            return 0;
        }
        let (w, h) = (i64::from(self.size.0), i64::from(self.size.1));
        let along = if self.vertical { w } else { h };
        let entry = |i: i64| self.rows[(2 * i + 1) as usize * n / (2 * along) as usize];
        let (fw, fh) = (w as f64, h as f64);
        let mut count = 0;
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        let mut start = 0;
        while start < along {
            let e = entry(start);
            let mut end = start + 1;
            while end < along && entry(end) == e {
                end += 1;
            }
            let [ox, sx, oy, sy] = e;
            let (run_x, run_y) = match self.vertical {
                true => ((start as f64, end as f64), (0.0, fh)),
                false => ((0.0, fw), (start as f64, end as f64)),
            };
            // Like the CPU's across_at and down_at, with the pixel's
            // center left to the interpolation.
            spans(&mut xs, run_x, (sx, ox * fw), fw, self.repeat);
            spans(
                &mut ys,
                run_y,
                (sy, fh * (1.0 - sy) - oy * fh),
                fh,
                self.repeat,
            );
            count += xs.len() * ys.len();
            for x in &xs {
                for y in &ys {
                    quad(
                        [x.to.0, y.to.0, x.to.1, y.to.1],
                        [x.from.0, y.from.0, x.from.1, y.from.1],
                    );
                }
            }
            start = end;
        }
        count
    }
}

/// A part of a run on one axis: its place on the target, and its place in the
/// source, which is 1 long.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    to: (f32, f32),
    from: (f32, f32),
}

/// Fills `out` with the parts of `run` on the target whose source point,
/// `scale * t + offset`, is on the `n` long source, or with `repeat` all of it.
fn spans(out: &mut Vec<Span>, run: (f64, f64), (scale, offset): (f64, f64), n: f64, repeat: bool) {
    out.clear();
    let at = |t: f64| scale * t + offset;
    let (first, last) = (at(run.0), at(run.1));
    // NaN and very distant points show nothing, as on the CPU. Only a point
    // past the frame can be that far, and this check keeps the sums below in
    // range.
    if !(first.abs() < 1e15 && last.abs() < 1e15) {
        return;
    }
    let mut push = |t0: f64, t1: f64, k: f64| {
        out.push(Span {
            to: (t0 as f32, t1 as f32),
            from: (
                ((at(t0) - k * n + RASTER_BIAS) / n) as f32,
                ((at(t1) - k * n + RASTER_BIAS) / n) as f32,
            ),
        });
    };
    if scale == 0.0 {
        let k = (first / n).floor();
        if repeat || k == 0.0 {
            push(run.0, run.1, k);
        }
        return;
    }
    let (lo, hi) = (first.min(last), first.max(last));
    let (k0, k1) = match repeat {
        true => ((lo / n).floor(), (hi / n).floor()),
        false => (0.0, 0.0),
    };
    // Far more than the quad limit allows, and known without going through them.
    if k1 - k0 > MOST_RASTER_QUADS as f64 {
        for _ in 0..=MOST_RASTER_QUADS {
            push(run.0, run.1, k0);
        }
        return;
    }
    let mut k = k0;
    while k <= k1 {
        let (a, b) = ((k * n - offset) / scale, ((k + 1.0) * n - offset) / scale);
        let (t0, t1) = (a.min(b).max(run.0), a.max(b).min(run.1));
        if t0 < t1 {
            push(t0, t1, k);
        }
        k += 1.0;
    }
}

/// The draws of a blur pass in the order they mix, up to five: the distance
/// from the middle in texels, and the weight in 16.16 of what the draw reads.
fn blur_draws(kernel: &BlurKernel) -> [Option<(f32, u32)>; 5] {
    let w = kernel.weights;
    // The nearer of two taps at `k` and the further just past it, as one read
    // between them, if there is anything to read.
    let pair = |k: usize, far: u32| {
        let weight = w[k] + far;
        (weight > 0).then(|| (k as f32 + far as f32 / weight as f32, weight))
    };
    let mut draws = [None; 5];
    let outer = match kernel.reach {
        4 => pair(3, w[4]),
        3 => pair(3, 0),
        _ => None,
    };
    let inner = match kernel.reach {
        1 => pair(1, 0),
        _ => pair(1, w[2]),
    };
    let mirrored = |d: Option<(f32, u32)>| d.map(|(at, weight)| (-at, weight));
    draws[0] = outer;
    draws[1] = mirrored(outer);
    draws[2] = inner;
    draws[3] = mirrored(inner);
    draws[4] = Some((0.0, w[0]));
    draws
}

/// A C string as text, if it is one.
///
/// # Safety
/// `s` is null or a valid C string.
unsafe fn text_of(s: *const std::ffi::c_char) -> String {
    if s.is_null() {
        return "unknown".to_string();
    }
    // SAFETY: as the caller says.
    unsafe { std::ffi::CStr::from_ptr(s) }
        .to_string_lossy()
        .into_owned()
}

/// Saves `0xAARRGGBB` pixels in the format of the bench's shots.
fn save_pam(path: &str, w: usize, h: usize, pixels: &[u32]) {
    let head =
        format!("P7\nWIDTH {w}\nHEIGHT {h}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n");
    let mut out = head.into_bytes();
    for p in pixels {
        out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]);
    }
    if let Err(e) = std::fs::write(path, out) {
        eprintln!("SB_GPU: {e}");
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        let pages = self.pages.iter().flatten().map(|p| p.texture);
        let [half0, half1] = self.half;
        let all = [
            self.frame,
            self.layer,
            self.spare,
            self.overlay,
            self.flat,
            self.inverted,
            self.from_cpu,
            half0,
            half1,
            self.atlas,
        ];
        // SAFETY: these belong to the renderer, and the frontend drops `self`
        // before it.
        for texture in pages.chain(all) {
            if !texture.is_null() {
                unsafe { SDL_DestroyTexture(texture) };
            }
        }
        // SAFETY: these were made in ColorFilter::new, and the renderer, made
        // for this path alone, is not used after this.
        unsafe {
            if let Some(c) = self.color_filter.take() {
                SDL_DestroyGPURenderState(c.state);
                SDL_ReleaseGPUShader(c.device, c.shader);
            }
            if self.alone {
                SDL_DestroyRenderer(self.renderer);
            }
        }
    }
}

/// The frontend's GPU paths: one for the main screens, and one with
/// its own pages and frame for a subprogram's screens. It also holds
/// who draws and why, in the words that About shows.
#[derive(Default)]
pub struct Paths {
    pub main: Option<Gpu>,
    pub sub: Option<Gpu>,
    /// The paths must be dropped, so that the CPU draws from now on.
    off: bool,
    /// The setting the paths were last started by.
    applied: Option<Renderer>,
    pub renderer_text: String,
}

impl Paths {
    /// Drops the paths, because everything on a renderer must be dropped
    /// before the renderer. The next [`Paths::follow`] starts them again.
    pub fn forget(&mut self) {
        (self.main, self.sub, self.off) = (None, None, false);
        self.applied = None;
    }

    /// Starts the main path again when the `renderer` setting is not the
    /// one it was started by, and drops the paths if they were turned off
    /// or the renderer has refused too many frames. Returns true if it
    /// started the path. The screens must then be drawn again. `font` is the
    /// screens' font, for the start-up test.
    pub fn follow(&mut self, canvas: &Canvas<Window>, renderer: Renderer, font: &Font) -> bool {
        let started = self.applied != Some(renderer);
        if started {
            self.applied = Some(renderer);
            drop(self.main.take());
            (self.sub, self.off) = (None, false);
            (self.main, self.renderer_text) = Gpu::start(canvas, renderer, font);
        }
        let refused = self.main.iter().chain(&self.sub).any(Gpu::given_up);
        if refused {
            eprintln!("SB_GPU: the renderer refused frames; staying on the CPU");
            self.renderer_text = "CPU (frames refused by the driver)".to_string();
        }
        if self.off || refused {
            (self.main, self.sub, self.off) = (None, None, false);
        }
        started
    }

    /// Makes the next [`Paths::follow`] drop the paths, with `renderer_text`
    /// as the text that says who draws from then on.
    pub fn turn_off(&mut self, renderer_text: &str) {
        self.renderer_text = renderer_text.to_string();
        self.off = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scaled(scale: f64, tx: f64) -> Affine {
        Affine {
            a: scale,
            d: scale,
            tx,
            ty: tx,
            ..Affine::IDENTITY
        }
    }

    #[test]
    fn a_vertex_out_of_reach_is_found_wherever_it_is() {
        let good = SDL_Vertex {
            position: SDL_FPoint { x: 10.0, y: -10.0 },
            color: WHITE,
            tex_coord: SDL_FPoint { x: 0.5, y: 0.25 },
        };
        assert!(in_reach(&[]));
        assert!(in_reach(&[good; 7]));
        for bad in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            MOST_REACH,
            -1e30,
        ] {
            for field in 0..4 {
                let mut odd = good;
                match field {
                    0 => odd.position.x = bad,
                    1 => odd.position.y = bad,
                    2 => odd.tex_coord.x = bad,
                    _ => odd.tex_coord.y = bad,
                }
                for at in 0..7 {
                    let mut verts = [good; 7];
                    verts[at] = odd;
                    assert!(!in_reach(&verts), "{bad} in field {field} at {at}");
                }
            }
        }
    }

    /// All of a kernel's weight is read, each tap at its place.
    #[test]
    fn a_blur_reads_every_tap_once() {
        for amount in [1, 2, 8, 16, 32, 64, 128, 384, 1000] {
            let kernel = filter::blur_kernel(amount);
            let draws: Vec<_> = blur_draws(&kernel).into_iter().flatten().collect();
            assert_eq!(draws.iter().map(|d| d.1).sum::<u32>(), kernel.total);
            for side in [1.0, -1.0] {
                // The sum of weight times place, on one side.
                let moment: f64 = (draws.iter().filter(|d| d.0 * side > 0.0))
                    .map(|d| f64::from(d.0.abs()) * f64::from(d.1))
                    .sum();
                let want: f64 = (1..=kernel.reach)
                    .map(|k| k as f64 * f64::from(kernel.weights[k]))
                    .sum();
                assert!((moment - want).abs() < want.max(1.0) * 1e-5, "{amount}");
            }
            assert_eq!(draws.last().map(|d| d.0), Some(0.0));
        }
    }

    /// The texel the quads give for each pixel, to compare with
    /// `cpu_raster`.
    fn strips_show(raster: &RasterStrips) -> Vec<Option<(u32, u32)>> {
        let (w, h) = raster.size;
        let mut shown = vec![None; (w * h) as usize];
        raster.quads(|to, from| {
            for y in 0..h {
                for x in 0..w {
                    let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                    if cx >= to[0] && cx < to[2] && cy >= to[1] && cy < to[3] {
                        let part = |p: f32, a: f32, b: f32, c: f32, d: f32| {
                            c + (d - c) * (p - a) / (b - a)
                        };
                        let u = part(cx, to[0], to[2], from[0], from[2]);
                        let v = part(cy, to[1], to[3], from[1], from[3]);
                        let texel = |t: f32, n: u32| ((t * n as f32) as u32).min(n - 1);
                        shown[(y * w + x) as usize] = Some((texel(u, w), texel(v, h)));
                    }
                }
            }
        });
        shown
    }

    fn cpu_raster(
        rows: &[[f64; 4]],
        (w, h): (u32, u32),
        repeat: bool,
        vertical: bool,
    ) -> Vec<Option<(u32, u32)>> {
        let mut source = Framebuffer::new(w, h);
        for (i, p) in source.pixels_mut().iter_mut().enumerate() {
            *p = i as u32 + 1;
        }
        let mut layer = source.clone();
        let all = rows.to_vec();
        let op = FilterOp::Raster {
            vertical,
            repeat,
            rows: 0..all.len(),
        };
        op.apply(&mut layer, 1, Compose::Normal, &all);
        layer
            .pixels()
            .iter()
            .map(|&p| (p != 0).then(|| ((p - 1) % w, (p - 1) / w)))
            .collect()
    }

    /// The strips take each pixel to the same texel as the CPU, for the forms a
    /// raster array comes in, moved, scaled, flipped and wrapped.
    #[test]
    fn strips_read_what_the_cpu_reads() {
        let size = (64, 48);
        let forms: [&[[f64; 4]]; 7] = [
            &[[0.0, 1.0, 0.0, 1.0]],
            &[[0.125, 1.0, 0.0, 1.0], [0.25, 1.0, 0.0, 1.0]],
            &[[0.3, 0.5, 0.1, 0.5]],
            &[[1.0, -1.0, 0.0, 1.0]],
            &[
                [-0.7, 3.0, 0.4, 2.5],
                [0.0, 1.0, 0.0, 1.0],
                [0.2, -2.0, 0.0, -1.5],
            ],
            &[[0.0, 0.0, 0.0, 0.0]],
            &[[5.3, 7.25, -3.1, 1.0]],
        ];
        for rows in forms {
            for repeat in [false, true] {
                for vertical in [false, true] {
                    let raster = RasterStrips {
                        rows,
                        vertical,
                        repeat,
                        size,
                    };
                    let want = cpu_raster(rows, size, repeat, vertical);
                    let got = strips_show(&raster);
                    let off = want.iter().zip(&got).filter(|(a, b)| a != b).count();
                    assert_eq!(off, 0, "{rows:?} repeat {repeat} vertical {vertical}");
                }
            }
        }
    }

    #[test]
    fn a_raster_wrapping_far_too_often_says_so() {
        let rows = [[0.0, 1e9, 0.0, 1.0]];
        let raster = RasterStrips {
            rows: &rows,
            vertical: false,
            repeat: true,
            size: (640, 360),
        };
        assert!(raster.quads(|_, _| {}) > MOST_RASTER_QUADS);
    }

    #[test]
    fn rounding_passes_and_a_wrong_sum_does_not() {
        let compared = |far, by_diff, alpha_more| Compared {
            pixels: 1000,
            by_diff,
            far,
            alpha_more,
            ..Compared::default()
        };
        // A driver that rounds differently: many off by a little, alpha too.
        let rounding = Compared {
            alpha_off: 900,
            ..compared(0, [100, 700, 200, 0], 0)
        };
        assert!(rounding.near(0.005) && rounding.within(0.005));
        // A pixel or two on edges.
        assert!(compared(5, [900, 90, 5, 5], 0).near(0.005));
        // A blend or a sample gone wrong.
        assert!(!compared(100, [900, 0, 0, 100], 0).near(0.005));
        assert!(!compared(0, [0, 0, 0, 100], 0).within(0.005));
        assert!(!compared(0, [900, 100, 0, 0], 100).within(0.005));
        // Nothing compared is no pass.
        assert!(!Compared::default().near(0.005));
    }

    /// One draw gives the same as the CPU's cover() with FADE and the darkening:
    /// one rounding of the two.
    #[test]
    fn fade_and_dimming_are_one_sum() {
        const DIM: u32 = sb_runtime::screen::DIM;
        for fade in [0_u32, 0x8040_80C0, 0xFF12_3456, 0x0120_3040] {
            for dimmed in [false, true] {
                for d in [0_u32, 1, 96, 200, 255] {
                    let c = fade_color(fade, dimmed);
                    let got = c.r + d as f32 / 255.0 * (1.0 - c.a);
                    let got = (got * 255.0).round() as u32;
                    let (a, r) = (fade >> 24, fade >> 16 & 0xFF);
                    let want = match dimmed {
                        false => (r * a + d * (255 - a) + 127) / 255,
                        true => ((r * a + d * (255 - a)) * DIM + 255 * 255 / 2) / (255 * 255),
                    };
                    assert_eq!(got, want, "{fade:X} {dimmed} {d}");
                }
            }
        }
    }

    #[test]
    fn what_cannot_tie_is_sampled_as_it_is() {
        let on = sampling(&scaled(1.0, 3.0), (16, 16), 1.0, (1.0, 1.0));
        assert_eq!((on.shift, on.down), ((0.0, 0.0), 0.0));
        let turn = (0.3_f64.sin(), 0.3_f64.cos());
        let m = Affine {
            a: turn.1,
            b: -turn.0,
            c: turn.0,
            d: turn.1,
            ..Affine::IDENTITY
        };
        let on = sampling(&m, (16, 16), 1.0, (1.0, 1.0));
        assert_eq!((on.shift, on.down), ((0.0, 0.0), 0.0));
    }

    /// A power of two at a scale of 1, on a half pixel: the higher texel, and
    /// moving the element down does not move what is under a pixel.
    #[test]
    fn a_tie_goes_as_the_cpu_rule_says() {
        let on = sampling(&scaled(1.0, 3.5), (16, 16), 1.0, (1.0, 1.0));
        assert_eq!(on.down, COVER_BIAS);
        assert_eq!(on.shift.0, TIE_BIAS);
        assert_eq!(on.shift.1, TIE_BIAS + COVER_BIAS);
    }
}
