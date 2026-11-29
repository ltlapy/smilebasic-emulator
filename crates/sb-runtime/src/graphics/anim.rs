//! Animation of sprites and text screens (SPANIM, TANIM, ANIMDEF):
//! keyframes that set or slide one property, played one frame at a time.

use sb_core::error::{Error, ErrorKind, Result};
use sb_core::value::Value;

use crate::runtime::checking;

/// The maximum number of keyframes in one animation.
pub const MAX_KEYS: usize = 32;
/// ANIMDEF numbers 0-1023.
pub const DEFINITIONS: usize = 1024;
/// One animation per target can run on a sprite at a time.
pub const TARGETS: usize = 8;
/// The variable (SPVAR, TVAR) that target "V" animates.
pub const ANIM_VAR: i32 = 7;

/// The property an animation changes, in SPCHK's bit order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Xy,
    Z,
    R,
    S,
    C,
    V,
    Uv,
    I,
}

/// The targets by number, as a numeric target argument gives them.
const BY_NUMBER: [Target; TARGETS] = [
    Target::Xy,
    Target::Z,
    Target::R,
    Target::S,
    Target::C,
    Target::V,
    Target::Uv,
    Target::I,
];

impl Target {
    pub fn index(self) -> usize {
        self as usize
    }

    /// Values per keyframe besides the time.
    pub fn items(self) -> usize {
        match self {
            Target::Xy | Target::S | Target::Uv => 2,
            _ => 1,
        }
    }
}

/// The target argument: a number (8 adds "relative", 16 "delete at the
/// end") or a name such as `"XY"`, `"XY+"` or `"XY+."`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub target: Target,
    pub relative: bool,
    pub delete: bool,
}

/// The bits of a numeric target argument: the target's index in
/// [`BY_NUMBER`], then "relative" and "delete at the end". Higher bits are
/// ignored.
const TARGET_BITS: i32 = 7;
const RELATIVE_BIT: i32 = 8;
const DELETE_BIT: i32 = 16;

/// A target name as SmileBASIC 4 reads it: the name is the string's first
/// letter, or its first two for XY and UV, in either case. After the name
/// only `+` and `.` count, anywhere and any number of times; everything
/// else is ignored, so `"C,"` is C and `"XYZ"` is XY.
fn parse_name(text: &[u16]) -> Option<Mode> {
    let letter = |i: usize| {
        text.get(i)
            .and_then(|&c| u8::try_from(c).ok())
            .map(|c| c.to_ascii_uppercase())
    };
    let (target, len) = match (letter(0)?, letter(1)) {
        (b'X', Some(b'Y')) => (Target::Xy, 2),
        (b'U', Some(b'V')) => (Target::Uv, 2),
        (b'Z', _) => (Target::Z, 1),
        (b'R', _) => (Target::R, 1),
        (b'S', _) => (Target::S, 1),
        (b'C', _) => (Target::C, 1),
        (b'V', _) => (Target::V, 1),
        (b'I', _) => (Target::I, 1),
        _ => return None,
    };
    let flags = &text[len..];
    Some(Mode {
        target,
        relative: flags.contains(&u16::from(b'+')),
        delete: flags.contains(&u16::from(b'.')),
    })
}

/// A string that names no target, or a negative number.
fn bad_target(detail: String) -> Error {
    Error::with_detail(ErrorKind::AnimationTypeMismatch, detail)
}

impl Mode {
    pub fn parse(v: &Value) -> Result<Mode> {
        checking(v, || match v {
            Value::Str(s) => {
                let text = s.borrow();
                parse_name(&text).ok_or_else(|| {
                    let shown = String::from_utf16_lossy(&text);
                    bad_target(format!("animation target \"{shown}\""))
                })
            }
            Value::Array(_) => Err(ErrorKind::AnimationTypeMismatch.into()),
            v => match v.to_int()? {
                n if n < 0 => Err(bad_target(format!("animation target {n}"))),
                n => Ok(Mode {
                    target: BY_NUMBER[(n & TARGET_BITS) as usize],
                    relative: n & RELATIVE_BIT != 0,
                    delete: n & DELETE_BIT != 0,
                }),
            },
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    /// Frames the key lasts; negative slides from the previous value.
    pub time: i32,
    pub values: [f64; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Anim {
    pub mode: Mode,
    pub keys: Vec<Key>,
    /// 0 repeats forever.
    pub loops: i32,
}

impl Anim {
    /// An animation from `time, item[, item]` groups.
    pub fn new(mode: Mode, data: &[f64], loops: i32) -> Result<Anim> {
        let per = 1 + mode.target.items();
        if data.is_empty() || !data.len().is_multiple_of(per) {
            return Err(Error::with_detail(
                ErrorKind::IllegalFunctionCall,
                format!("{per} values per key"),
            ));
        }
        if data.len() / per > MAX_KEYS {
            return Err(Error::with_detail(
                ErrorKind::AnimationTooLong,
                format!("{} keys (32 at most)", data.len() / per),
            ));
        }
        if loops < 0 {
            return Err(Error::with_detail(
                ErrorKind::OutOfRange,
                format!("loop count {loops}"),
            ));
        }
        // Whole-number targets are kept in 16 bits, and refuse wider values.
        if whole(mode.target)
            && let Some(v) = data
                .chunks_exact(per)
                .flat_map(|k| &k[1..])
                .find(|&&v| i16::try_from(v as i32).is_err())
        {
            return Err(Error::with_detail(
                ErrorKind::OutOfRange,
                format!("animation value {v}"),
            ));
        }
        let value = |v: f64| match whole(mode.target) {
            true => whole_value(v),
            false => v,
        };
        let keys: Vec<Key> = data
            .chunks_exact(per)
            .map(|k| Key {
                time: k[0] as i32,
                values: [value(k[1]), value(k.get(2).copied().unwrap_or(0.0))],
            })
            .collect();
        // Checked on hardware: a key of time 0 is refused.
        if let Some(i) = keys.iter().position(|k| k.time == 0) {
            return Err(Error::with_detail(
                ErrorKind::IllegalAnimationData,
                format!("key {} lasts 0 frames", i + 1),
            ));
        }
        Ok(Anim { mode, keys, loops })
    }
}

/// Something animations play on.
pub trait Animated {
    /// The current value of a target.
    fn value(&self, target: Target) -> [f64; 2];
    fn set_value(&mut self, target: Target, v: [f64; 2]);
}

fn channels(c: f64) -> [f64; 4] {
    (c as i64 as u32).to_be_bytes().map(f64::from)
}

fn from_channels(c: [f64; 4]) -> f64 {
    f64::from(u32::from_be_bytes(c.map(|x| x.clamp(0.0, 255.0) as u8)))
}

/// Whether a target's values are whole numbers, kept in 16 bits while it
/// plays.
fn whole(target: Target) -> bool {
    matches!(target, Target::Xy | Target::Z | Target::Uv | Target::I)
}

fn whole_value(v: f64) -> f64 {
    f64::from(v as i32 as i16)
}

/// `a` moved toward `b` on frame `elapsed` of `frames`, the two ends
/// weighted by the frames left and gone. Whole-number targets divide
/// their sum and drop the fraction: 0 to 3 over three frames goes 1, 2, 3.
/// Colors, rotation and scale mix in single precision, so that &HFF to
/// &HFF over three frames passes &HFF and &HFE, and colors round down.
/// "V" mixes in double precision.
fn mix(target: Target, a: [f64; 2], b: [f64; 2], (elapsed, frames): (u32, u32)) -> [f64; 2] {
    if whole(target) {
        let (left, gone) = (i64::from(frames - elapsed), i64::from(elapsed));
        return std::array::from_fn(|i| {
            ((a[i] as i64 * left + b[i] as i64 * gone) / i64::from(frames)) as f64
        });
    }
    if target == Target::V {
        let left = f64::from(frames - elapsed) / f64::from(frames);
        return [a[0] * left + b[0] * (1.0 - left), 0.0];
    }
    let left = (frames - elapsed) as f32 / frames as f32;
    let weigh = |a: f64, b: f64| a as f32 * left + b as f32 * (1.0 - left);
    if target == Target::C {
        let (a, b) = (channels(a[0]), channels(b[0]));
        let c = std::array::from_fn(|i| f64::from(weigh(a[i], b[i]).floor()));
        return [from_channels(c), 0.0];
    }
    [weigh(a[0], b[0]), weigh(a[1], b[1])].map(f64::from)
}

/// A relative key's value: the start value plus the value of the key, or
/// for colors the two multiplied per channel and divided by 256, rounding down
/// (checked on hardware: &HFF times &HFF gives &HFE).
fn offset(target: Target, base: [f64; 2], by: [f64; 2]) -> [f64; 2] {
    if target == Target::C {
        let (a, b) = (channels(base[0]), channels(by[0]));
        let c = std::array::from_fn(|i| (a[i] * b[i] / 256.0).floor());
        return [from_channels(c), 0.0];
    }
    let sum = [base[0] + by[0], base[1] + by[1]];
    match whole(target) {
        true => sum.map(whole_value),
        false => sum,
    }
}

/// An animation playing on a sprite or text screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    anim: Anim,
    /// The value when the animation was set, which relative keys add to.
    base: [f64; 2],
    /// The start value of a sliding key: the value the previous key ended on.
    from: [f64; 2],
    key: usize,
    /// Frames of the current key played.
    elapsed: u32,
    loops_done: i32,
    /// Whether the last frame played was part of a slide.
    slid: bool,
}

impl Track {
    pub fn new(anim: Anim, on: &impl Animated) -> Track {
        let mut base = on.value(anim.mode.target);
        if whole(anim.mode.target) {
            base = base.map(whole_value);
        }
        Track {
            anim,
            base,
            from: base,
            key: 0,
            elapsed: 0,
            loops_done: 0,
            slid: false,
        }
    }

    pub fn mode(&self) -> Mode {
        self.anim.mode
    }

    pub fn slid(&self) -> bool {
        self.slid
    }

    fn key_value(&self) -> [f64; 2] {
        let values = self.anim.keys[self.key].values;
        if self.anim.mode.relative {
            offset(self.anim.mode.target, self.base, values)
        } else {
            values
        }
    }

    /// Moves to the next key; false once the last loop has ended.
    fn next_key(&mut self, ended_on: [f64; 2]) -> bool {
        self.from = ended_on;
        self.elapsed = 0;
        self.key += 1;
        if self.key == self.anim.keys.len() {
            self.key = 0;
            self.loops_done += 1;
            if self.anim.loops != 0 && self.loops_done >= self.anim.loops {
                return false;
            }
            // Each loop's first key slides from the value the animation
            // started on, not from where the last key ended.
            self.from = self.base;
        }
        true
    }

    /// Plays one frame; false once the animation has ended.
    // A key of time T shows its value (or the slide's steps) on T frames,
    // starting on the frame after SPANIM.
    pub fn step(&mut self, on: &mut impl Animated) -> bool {
        let target = self.anim.mode.target;
        let time = self.anim.keys[self.key].time;
        let frames = time.unsigned_abs();
        let to = self.key_value();
        self.elapsed += 1;
        self.slid = time < 0;
        let value = if time < 0 {
            mix(target, self.from, to, (self.elapsed, frames))
        } else {
            to
        };
        on.set_value(target, value);
        self.elapsed < frames || self.next_key(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::sprites::{DEFS, Sprite, SpriteDef, WithDefs};

    fn mode(target: Target) -> Mode {
        Mode {
            target,
            relative: false,
            delete: false,
        }
    }

    fn sprite() -> Sprite {
        let mut s = crate::graphics::sprites::Sprites::default().list()[0].clone();
        s.used = true;
        s
    }

    fn play(track: &mut Track, s: &mut Sprite, frames: usize) -> Vec<(f64, f64, bool)> {
        let defs = vec![SpriteDef::default(); DEFS];
        (0..frames)
            .map(|_| {
                let going = track.step(&mut WithDefs::new(s, &defs));
                (s.pos.0, s.pos.1, going)
            })
            .collect()
    }

    #[test]
    fn parses_targets() {
        let s = |t: &str| Value::Str(sb_core::value::new_str(t.encode_utf16().collect()));
        let parsed = |v: Value| {
            let m = Mode::parse(&v).unwrap();
            (m.target, m.relative, m.delete)
        };
        let refused = |v: Value| Mode::parse(&v).unwrap_err().kind;
        use Target::*;
        for (name, target) in [
            ("XY", Xy),
            ("Z", Z),
            ("R", R),
            ("S", S),
            ("C", C),
            ("V", V),
            ("UV", Uv),
            ("I", I),
        ] {
            assert_eq!(parsed(s(name)), (target, false, false), "{name}");
        }
        assert_eq!(parsed(s("xy+.")), (Xy, true, true));
        assert_eq!(parsed(s("xY")), (Xy, false, false));
        assert_eq!(parsed(s("uV+")), (Uv, true, false));
        // Only the first letters name the target; the rest only adds flags.
        assert_eq!(parsed(s("C,")), (C, false, false));
        assert_eq!(parsed(s("S ")), (S, false, false));
        assert_eq!(parsed(s("XYZ")), (Xy, false, false));
        assert_eq!(parsed(s("Color")), (C, false, false));
        assert_eq!(parsed(s("XY++")), (Xy, true, false));
        assert_eq!(parsed(s("XY..")), (Xy, false, true));
        assert_eq!(parsed(s("R.+")), (R, true, true));
        assert_eq!(parsed(s("Z ,+ x .")), (Z, true, true));
        assert_eq!(parsed(s("UVX+")), (Uv, true, false));
        for bad in ["", "Q", "X", "U", "X+", " XY", "+XY", "ＸＹ", "\u{e9}"] {
            assert_eq!(refused(s(bad)), ErrorKind::AnimationTypeMismatch, "{bad:?}");
        }
        assert_eq!(parsed(Value::Int(6 + 16)), (Uv, false, true));
        assert_eq!(parsed(Value::Int(4 + 8)), (C, true, false));
        assert_eq!(parsed(Value::Real(2.9)), (R, false, false));
        // Bits past 16 are ignored: 32 is XY, 100 is C.
        assert_eq!(parsed(Value::Int(32)), (Xy, false, false));
        assert_eq!(parsed(Value::Int(100)), (C, false, false));
        assert_eq!(refused(Value::Int(-1)), ErrorKind::AnimationTypeMismatch);
    }

    #[test]
    fn checks_the_data() {
        assert!(Anim::new(mode(Target::Xy), &[1.0, 2.0], 1).is_err());
        assert!(Anim::new(mode(Target::Z), &[], 1).is_err());
        assert!(Anim::new(mode(Target::Z), &[1.0; 66], 1).is_err());
        assert!(Anim::new(mode(Target::Z), &[1.0; 64], 1).is_ok());
        assert!(Anim::new(mode(Target::Z), &[1.0, 1.0], -1).is_err());
        let zero = Anim::new(mode(Target::Z), &[1.0, 1.0, 0.0, 2.0], 1).unwrap_err();
        assert_eq!(zero.kind, ErrorKind::IllegalAnimationData);
    }

    #[test]
    fn holds_then_slides() {
        let anim = Anim::new(mode(Target::Xy), &[2.0, 10.0, 20.0, -2.0, 20.0, 40.0], 1).unwrap();
        let mut s = sprite();
        let mut t = Track::new(anim, &WithDefs::new(&mut s, &[]));
        assert_eq!(
            play(&mut t, &mut s, 4),
            [
                (10.0, 20.0, true),
                (10.0, 20.0, true),
                (15.0, 30.0, true),
                (20.0, 40.0, false),
            ]
        );
    }

    #[test]
    fn relative_keys_add_to_the_start_and_loops_repeat() {
        let anim = Anim::new(
            Mode {
                relative: true,
                ..mode(Target::Xy)
            },
            &[-2.0, 10.0, 0.0, 1.0, 0.0, 0.0],
            2,
        )
        .unwrap();
        let mut s = sprite();
        s.pos = (100.0, 50.0);
        let mut t = Track::new(anim, &WithDefs::new(&mut s, &[]));
        // The second key snaps back for a frame, and the next loop slides
        // from the start again.
        assert_eq!(
            play(&mut t, &mut s, 6),
            [
                (105.0, 50.0, true),
                (110.0, 50.0, true),
                (100.0, 50.0, true),
                (105.0, 50.0, true),
                (110.0, 50.0, true),
                (100.0, 50.0, false),
            ]
        );
    }

    /// TEST74: on every loop, the first key slides again from the value
    /// the animation started on.
    #[test]
    fn loops_slide_from_the_start_value() {
        let anim = Anim::new(mode(Target::I), &[-4.0, 1.0, -4.0, 2.0, -4.0, 3.0], 0).unwrap();
        let defs = vec![SpriteDef::default(); DEFS];
        let mut s = sprite();
        let mut t = Track::new(anim, &WithDefs::new(&mut s, &defs));
        let seen: Vec<i32> = (0..24)
            .map(|_| {
                t.step(&mut WithDefs::new(&mut s, &defs));
                WithDefs::new(&mut s, &defs).value(Target::I)[0] as i32
            })
            .collect();
        let samples: Vec<i32> = seen.iter().skip(1).step_by(2).copied().collect();
        assert_eq!(samples, [0, 1, 1, 2, 2, 3, 0, 1, 1, 2, 2, 3]);
    }

    #[test]
    fn colors_slide_per_channel() {
        let anim = Anim::new(mode(Target::C), &[-2.0, f64::from(0xFF00_0000u32)], 0).unwrap();
        let mut s = sprite();
        s.color = 0x80FF_FF00;
        let defs = vec![SpriteDef::default(); DEFS];
        let mut t = Track::new(anim, &WithDefs::new(&mut s, &defs));
        assert!(t.step(&mut WithDefs::new(&mut s, &defs)));
        assert_eq!(s.color, 0xBF7F_7F00);
    }

    /// TEST56: whole-number targets divide, so a slide that lands on whole
    /// numbers shows them, and "V" keeps its fractions.
    #[test]
    fn whole_targets_slide_in_whole_numbers() {
        let anim = Anim::new(mode(Target::Xy), &[-3.0, 3.0, 7.0], 0).unwrap();
        let defs = vec![SpriteDef::default(); DEFS];
        let mut s = sprite();
        let mut t = Track::new(anim, &WithDefs::new(&mut s, &defs));
        let seen: Vec<_> = play(&mut t, &mut s, 3).iter().map(|p| (p.0, p.1)).collect();
        assert_eq!(seen, [(1.0, 2.0), (2.0, 4.0), (3.0, 7.0)]);
        assert_eq!(
            mix(Target::V, [0.0, 0.0], [1.0, 0.0], (1, 3))[0],
            1.0 - 2.0 / 3.0
        );
        assert_eq!(
            mix(Target::R, [0.0, 0.0], [3.0, 0.0], (1, 3))[0],
            f64::from(3.0f32 * (1.0 - 2.0f32 / 3.0))
        );
        // Keys and the start are cut to whole numbers.
        let anim = Anim::new(mode(Target::Xy), &[1.0, 10.75, -2.5], 1).unwrap();
        assert_eq!(anim.keys[0].values, [10.0, -2.0]);
    }

    /// TEST47 part 20, read back on hardware: over three frames, X goes
    /// 0, -3, -6, -10 and the alpha of the colors dips to &HFE on the second.
    #[test]
    fn slides_round_like_hardware() {
        let anim = Anim::new(mode(Target::Xy), &[-3.0, -10.0, -10.0], 0).unwrap();
        let defs = vec![SpriteDef::default(); DEFS];
        let mut s = sprite();
        let mut t = Track::new(anim, &WithDefs::new(&mut s, &defs));
        let xs: Vec<f64> = play(&mut t, &mut s, 3).iter().map(|p| p.0).collect();
        assert_eq!(xs, [-3.0, -6.0, -10.0]);
        for (from, to, seen) in [
            (
                0xFF00_0000u32,
                0xFF0A_0A0Au32,
                [0xFF03_0303u32, 0xFE06_0606, 0xFF0A_0A0A],
            ),
            (
                0xFF0A_0A0A,
                0xFF00_0000,
                [0xFF06_0606, 0xFE03_0303, 0xFF00_0000],
            ),
        ] {
            let anim = Anim::new(mode(Target::C), &[-3.0, f64::from(to)], 0).unwrap();
            let mut s = sprite();
            s.color = from;
            let mut t = Track::new(anim, &WithDefs::new(&mut s, &defs));
            for expected in seen {
                t.step(&mut WithDefs::new(&mut s, &defs));
                assert_eq!(s.color, expected, "{from:X}");
            }
        }
    }
}
