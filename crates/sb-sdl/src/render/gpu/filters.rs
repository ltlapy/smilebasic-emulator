//! The GPU path's filters: raster, mosaic, blur and the color filter, drawn
//! on half-size targets and as strips of the layer.

use std::ptr::null_mut;

use sb_runtime::graphics::compose::Compose;
use sb_runtime::graphics::filter::{self, BlurKernel, FilterOp, MosaicGrid};
use sb_runtime::graphics::scene::{LayerPass, Scene};
use sdl3::sys::blendmode::{
    SDL_BLENDMODE_BLEND, SDL_BLENDMODE_BLEND_PREMULTIPLIED, SDL_BLENDMODE_NONE, SDL_BlendMode,
};
use sdl3::sys::gpu::{
    SDL_CreateGPUShader, SDL_GPU_SHADERFORMAT_SPIRV, SDL_GPU_SHADERSTAGE_FRAGMENT, SDL_GPUDevice,
    SDL_GPUShader, SDL_GPUShaderCreateInfo, SDL_GetGPUShaderFormats, SDL_ReleaseGPUShader,
};
use sdl3::sys::pixels::SDL_FColor;
use sdl3::sys::rect::SDL_FPoint;
use sdl3::sys::render::{
    SDL_CreateGPURenderState, SDL_FlushRenderer, SDL_GPURenderState, SDL_GPURenderStateCreateInfo,
    SDL_GetGPURendererDevice, SDL_Renderer, SDL_SetGPURenderState,
    SDL_SetGPURenderStateFragmentUniforms, SDL_SetRenderDrawBlendMode, SDL_SetTextureBlendMode,
    SDL_SetTextureScaleMode, SDL_TEXTUREACCESS_TARGET, SDL_Texture, SDL_Vertex,
};
use sdl3::sys::surface::{SDL_SCALEMODE_LINEAR, SDL_SCALEMODE_NEAREST, SDL_ScaleMode};

use super::{Batch, Gpu, MOST_RASTER_QUADS, RASTER_BIAS, ROW_BIAS, Reason, WHITE, fcolor};

/// The color filter's shader, on a GPU device that can take it.
pub(super) struct ColorFilter {
    pub(super) device: *mut SDL_GPUDevice,
    pub(super) shader: *mut SDL_GPUShader,
    pub(super) state: *mut SDL_GPURenderState,
}

/// The color filter's compiled shader; see shaders/README.md.
static COLOR_FILTER_SPIRV: &[u8] = include_bytes!("../../../shaders/color_filter.frag.spv");

impl ColorFilter {
    /// None when the renderer has no GPU device, or one that refuses the filter.
    /// The filter then stays on the CPU.
    pub(super) fn new(renderer: *mut SDL_Renderer) -> Option<ColorFilter> {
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

/// Whether a filter is a color filter that changes anything. On the CPU, one left
/// at zero changes nothing.
pub(super) fn has_color(filter: &FilterOp) -> bool {
    matches!(filter, &FilterOp::Color { hue, saturation, value }
        if !(hue.rem_euclid(360.0) == 0.0 && saturation == 0.0 && value == 0.0))
}

/// LFILTER's raster deformation as quads, with no shader. On a run of rows (or for
/// type 4, columns) with the same entry, a source point moves steadily with the
/// pixel. So a nearest texture read between the ends of the run shows what the
/// CPU's sum gives each pixel. The frame's wrapping or its edge splits a run
/// across, where the source point crosses it.
pub(super) struct RasterStrips<'a> {
    pub(super) rows: &'a [[f64; 4]],
    pub(super) vertical: bool,
    pub(super) repeat: bool,
    pub(super) size: (u32, u32),
}

impl RasterStrips<'_> {
    /// Passes each quad to `quad`, as left, top, right, bottom on the target and
    /// in the source, with the texture 1 long in each direction. Returns the
    /// number of quads.
    pub(super) fn quads(&self, mut quad: impl FnMut([f32; 4], [f32; 4])) -> usize {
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
    pub(super) to: (f32, f32),
    pub(super) from: (f32, f32),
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
pub(super) fn blur_draws(kernel: &BlurKernel) -> [Option<(f32, u32)>; 5] {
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

impl Gpu {
    /// Applies a layer's filter on the current target: the frame for a direct
    /// layer, and the layer target otherwise.
    pub(super) fn filter(&mut self, scene: &Scene, pass: &LayerPass) -> Result<(), Reason> {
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
    pub(super) fn make_opaque(&mut self) {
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
    pub(super) fn color_filter(&mut self, pass: &LayerPass, hue: f64, saturation: f64, value: f64) {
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
}
