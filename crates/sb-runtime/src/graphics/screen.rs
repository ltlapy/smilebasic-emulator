//! The resolution and how it is shown (XSCREEN's [`ScreenMode`]), and FADE's
//! color over everything ([`Fade`]). The commands that set them, and those
//! that place text screens and layers, are in [`crate::commands::screen`].

/// XSCREEN: the screen's resolution and how it is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenMode {
    pub width: u32,
    pub height: u32,
    /// Each pixel is drawn as `sample` x `sample` finer ones, so that
    /// rotated and scaled elements look smoother.
    pub sample: u32,
    pub filter: Filter,
    /// Width over height on the display; `None` for square pixels.
    pub aspect: Option<f64>,
}

impl ScreenMode {
    /// `width` x `height` with square pixels, sampled once each and
    /// shown with bilinear filtering, which are XSCREEN's defaults.
    pub fn new(width: u32, height: u32) -> ScreenMode {
        ScreenMode {
            width,
            height,
            sample: 1,
            filter: Filter::Bilinear,
            aspect: None,
        }
    }

    /// The frame's size in its finer pixels.
    pub fn frame(&self) -> (u32, u32) {
        (self.width * self.sample, self.height * self.sample)
    }

    pub fn aspect(&self) -> f64 {
        self.aspect
            .unwrap_or(f64::from(self.width) / f64::from(self.height))
    }
}

/// The filter that scales the frame to the display: XSCREEN's composite
/// mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Bilinear,
    SmartNearest,
    Nearest,
}

impl Filter {
    pub(crate) fn from_int(n: i32) -> Option<Filter> {
        [Filter::Bilinear, Filter::SmartNearest, Filter::Nearest]
            .get(usize::try_from(n).ok()?)
            .copied()
    }
}

/// FADE: a color over the whole screen, and its change to another one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Fade {
    pub(crate) color: u32,
    from: u32,
    to: u32,
    /// The frames the change takes, and the frames elapsed; equal when it
    /// is done.
    frames: u32,
    elapsed: u32,
}

impl Fade {
    pub(crate) fn start(&mut self, to: u32, frames: u32) {
        // A clear end takes the color of the other end, so only the alpha
        // changes (checked on hardware, fading from and to clear colors).
        let clear = |c: u32| c >> 24 == 0;
        let from = match self.color {
            c if clear(c) => to & 0x00FF_FFFF,
            c => c,
        };
        let to_reached = match to {
            c if clear(c) && frames > 0 => from & 0x00FF_FFFF,
            c => c,
        };
        *self = Fade {
            color: if frames == 0 { to } else { from },
            from,
            to: to_reached,
            frames,
            elapsed: 0,
        };
    }

    pub(crate) fn fading(&self) -> bool {
        self.elapsed < self.frames
    }

    /// One frame of the change: each channel is the two ends mixed in
    /// single precision and rounded down, which gives the hardware's
    /// values (&HFF to 0 over 3 frames passes &HA9 and &H54).
    pub(crate) fn step(&mut self) {
        if !self.fading() {
            return;
        }
        self.elapsed += 1;
        let f = self.elapsed as f32 / self.frames as f32;
        self.color = (0..4).fold(0, |c, i| {
            let shift = i * 8;
            let a = (self.from >> shift & 0xFF) as f32;
            let b = (self.to >> shift & 0xFF) as f32;
            c | ((a * (1.0 - f) + b * f).floor() as u32) << shift
        });
    }
}

/// Covers `pixels` with FADE's color, mixing each channel with it
/// by its alpha, and darkens them to 224/255 when `dim` is set, both
/// in one step with one rounding. The alpha is unchanged.
pub(crate) fn cover(color: u32, pixels: &mut [u32], dim: bool) {
    let a = color >> 24;
    match (a, dim) {
        (0, false) => {}
        (0, true) => darken(pixels),
        (_, false) => {
            let mix = |p: u32, c: u32, shift: u32| {
                let (p, c) = (p >> shift & 0xFF, c >> shift & 0xFF);
                ((c * a + p * (255 - a) + 127) / 255) << shift
            };
            for p in pixels {
                *p = *p & 0xFF00_0000 | mix(*p, color, 16) | mix(*p, color, 8) | mix(*p, color, 0);
            }
        }
        (_, true) => {
            let mix = |p: u32, c: u32, shift: u32| {
                let (p, c) = (p >> shift & 0xFF, c >> shift & 0xFF);
                (((c * a + p * (255 - a)) * DIM + 255 * 255 / 2) / (255 * 255)) << shift
            };
            for p in pixels {
                *p = *p & 0xFF00_0000 | mix(*p, color, 16) | mix(*p, color, 8) | mix(*p, color, 0);
            }
        }
    }
}

/// The level, out of 255, that the side without the focus is darkened to
/// while a subprogram runs.
pub const DIM: u32 = 224;

/// Darkens each channel to [`DIM`]/255, rounded to the nearest: 255 to
/// 224, 248 to 218, 96 to 84.
pub(crate) fn darken(pixels: &mut [u32]) {
    for p in pixels {
        // Red and blue in one go, then green, 16 bits apiece: each
        // product is below 2^16, so (x + 128 + (x+128)/256) / 256 is
        // x/255 rounded, without carrying into the next lane.
        let lanes = |x: u32| {
            let t = x + 0x0080_0080;
            ((t + (t >> 8 & 0x00FF_00FF)) >> 8) & 0x00FF_00FF
        };
        let rb = lanes((*p & 0x00FF_00FF) * DIM);
        let g = lanes((*p >> 8 & 0xFF) * DIM) << 8;
        *p = *p & 0xFF00_0000 | rb | g;
    }
}
