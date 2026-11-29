//! Sprites 0-4095 and their definition templates (SPDEF). Sprite
//! `#GSPRITE` (4095) shows the graphic page GRP0 from start-up.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use sb_core::memory;
use sb_core::value::Value;

use crate::graphics::anim::{self, ANIM_VAR, Anim, Animated, Target, Track};
use crate::graphics::collision::{Body, Collision, HitInfo, Search};
use crate::graphics::compose::Affine;
use crate::graphics::framebuffer::Framebuffer;
use crate::graphics::raster;
use crate::graphics::scene::SpriteItem;
use crate::graphics::{GRP_SIZE, Graphics, PAGES, multiply};

pub const SPRITES: usize = 4096;
pub const DEFS: usize = 8192;
/// Templates in the first release's table.
pub const FIRST_RELEASE_DEFS: usize = 4096;
/// `#GSPRITE`: the sprite that shows the graphic screen.
pub const GSPRITE: usize = 4095;
/// SPPAGE at start-up: sprites take their images from GRP4.
const DEFAULT_PAGE: i32 = 4;

/// Attribute bits (`#A_ROT90` and so on).
pub mod attr {
    pub const ROTATION: i32 = 0b11;
    pub const REVH: i32 = 0b100;
    pub const REVV: i32 = 0b1000;
    pub const ADD: i32 = 0b1_0000;
}

/// SPLINK flags: what a child takes from its parent besides position and Z.
pub mod link {
    /// Shown only while the parent is shown, and cleared a frame after the
    /// parent is cleared.
    pub const SHOWN: i32 = 1;
    pub const ROTATION: i32 = 2;
    pub const SCALE: i32 = 4;
    pub const COLOR: i32 = 8;
    pub const LAYER: i32 = 16;
}

/// An SPDEF template: image rectangle, home point and attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpriteDef {
    pub u: i32,
    pub v: i32,
    pub w: i32,
    pub h: i32,
    pub hx: i32,
    pub hy: i32,
    pub attr: i32,
}

/// Bytes per template as SmileBASIC 4 stores them: seven u16.
pub const DEF_BYTES: usize = 14;

impl SpriteDef {
    fn from_bytes(b: &[u8]) -> SpriteDef {
        let f = |i: usize| i32::from(u16::from_le_bytes([b[2 * i], b[2 * i + 1]]));
        SpriteDef {
            u: f(0),
            v: f(1),
            w: f(2),
            h: f(3),
            hx: f(4),
            hy: f(5),
            attr: f(6),
        }
    }

    fn fits_page(&self) -> bool {
        self.u + self.w <= GRP_SIZE && self.v + self.h <= GRP_SIZE && self.attr < 32
    }
}

/// Reads a table of [`DEFS`] templates.
pub fn defs_from_bytes(bytes: &[u8]) -> Option<Vec<SpriteDef>> {
    if bytes.len() != DEFS * DEF_BYTES {
        return None;
    }
    let defs: Vec<SpriteDef> = bytes
        .chunks_exact(DEF_BYTES)
        .map(SpriteDef::from_bytes)
        .collect();
    defs.iter().all(SpriteDef::fits_page).then_some(defs)
}

/// Templates for when none were imported: a grid of 16x16 cells.
// A stand-in; SmileBASIC 4's own table is imported from the user's copy.
fn grid_defs() -> Vec<SpriteDef> {
    (0..DEFS as i32)
        .map(|n| SpriteDef {
            u: n % 128 * 16,
            v: n / 128 * 16,
            w: 16,
            h: 16,
            ..SpriteDef::default()
        })
        .collect()
}

/// A sprite with the templates that animating its definition number
/// (target "I") takes.
pub struct WithDefs<'a> {
    sprite: &'a mut Sprite,
    defs: &'a [SpriteDef],
}

impl<'a> WithDefs<'a> {
    pub fn new(sprite: &'a mut Sprite, defs: &'a [SpriteDef]) -> WithDefs<'a> {
        WithDefs { sprite, defs }
    }
}

impl Animated for WithDefs<'_> {
    fn value(&self, target: Target) -> [f64; 2] {
        let s = &self.sprite;
        match target {
            Target::Xy => [s.pos.0, s.pos.1],
            Target::Z => [f64::from(s.z), 0.0],
            Target::R => [s.rot, 0.0],
            Target::S => [s.scale.0, s.scale.1],
            Target::C => [f64::from(s.color), 0.0],
            Target::V => [var_number(&s.vars), 0.0],
            Target::Uv => [f64::from(s.u), f64::from(s.v)],
            Target::I => [f64::from(s.def), 0.0],
        }
    }

    // Integer properties take the value rounded towards zero.
    fn set_value(&mut self, target: Target, v: [f64; 2]) {
        let s = &mut self.sprite;
        match target {
            Target::Xy => s.pos = (v[0], v[1]),
            Target::Z => s.z = (v[0] as i32).clamp(-4095, 4095),
            Target::R => s.rot = single(v[0]),
            Target::S => s.scale = (single(v[0]), single(v[1])),
            Target::C => s.color = v[0] as i64 as u32,
            Target::V => s.vars.set_seven(Value::Real(v[0])),
            Target::Uv => (s.u, s.v) = (v[0] as i32, v[1] as i32),
            Target::I => {
                let n = (v[0] as i32).clamp(0, DEFS as i32 - 1);
                if let Some(def) = self.defs.get(n as usize) {
                    s.set_def(n, def);
                }
            }
        }
    }
}

/// Variable 7, which target "V" animates, as a number.
pub fn var_number(vars: &Vars) -> f64 {
    vars.seven.to_real().unwrap_or(0.0)
}

/// Keys of SPVAR's and TVAR's variables up to this many characters are
/// looked up. A longer key is never found.
pub const MAX_KEY: usize = 1024;
/// The most variables that all the sprites and text screens of one program
/// can have.
/// SmileBASIC 4 takes each from a pool of this many small blocks, which
/// short strings share.
pub const MAX_ENTRIES: usize = 2_097_152;

/// A key of a sprite or text screen variable (SPVAR, TVAR), as stored: a
/// number or a string with ASCII a-z in upper case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKey<'a> {
    Int(i32),
    Str(&'a [u16]),
}

/// A key as a command looks it up.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Key<'a> {
    /// Variable 7, which has its own place for target "V".
    Seven,
    Int(i32),
    Str(&'a [u16]),
    /// Over [`MAX_KEY`] characters.
    Unfound,
}

/// Returns the FREEMEM bytes that a new variable takes: none for a
/// number key or a key of up to 16 characters, which SmileBASIC 4 keeps in
/// its small blocks, and a separate block for a longer key.
// A key of 20-23 characters takes 192 bytes.
// UNVERIFIED: other lengths: 32 bytes plus the size of the key, rounded up
// to 64 bytes and at least 128, plus 64 bytes for the block.
pub fn entry_bytes(chars: usize) -> usize {
    let size = 32 + 2 * chars;
    if size <= 64 {
        return 0;
    }
    size.div_ceil(64).max(2) * 64 + 64
}

type VarMap<K> = HashMap<K, Value, BuildHasherDefault<VarHasher>>;

/// SPVAR's and TVAR's variables of one sprite or text screen.
#[derive(Clone, Debug)]
pub struct Vars {
    seven: Value,
    ints: VarMap<i32>,
    strs: VarMap<Box<[u16]>>,
}

impl Default for Vars {
    fn default() -> Vars {
        Vars {
            seven: Value::Int(0),
            ints: VarMap::default(),
            strs: VarMap::default(),
        }
    }
}

impl Vars {
    /// A variable, if it is there. Variable 7 always is.
    #[inline]
    pub(crate) fn get(&self, key: Key) -> Option<&Value> {
        match key {
            Key::Seven => Some(&self.seven),
            Key::Int(n) => self.ints.get(&n),
            Key::Str(s) => self.strs.get(s),
            Key::Unfound => None,
        }
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, key: Key) -> Option<&mut Value> {
        match key {
            Key::Seven => Some(&mut self.seven),
            Key::Int(n) => self.ints.get_mut(&n),
            Key::Str(s) => self.strs.get_mut(s),
            Key::Unfound => None,
        }
    }

    /// Adds a variable that [`Vars::get`] did not find.
    pub(crate) fn insert(&mut self, key: Key, value: Value) {
        match key {
            Key::Seven => self.seven = value,
            Key::Int(n) => drop(self.ints.insert(n, value)),
            Key::Str(s) => drop(self.strs.insert(s.into(), value)),
            Key::Unfound => {}
        }
    }

    pub(crate) fn remove(&mut self, key: Key) {
        match key {
            Key::Seven => self.seven = Value::Int(0),
            Key::Int(n) => drop(self.ints.remove(&n)),
            Key::Str(s) => drop(self.strs.remove(s)),
            Key::Unfound => {}
        }
    }

    pub fn clear(&mut self) {
        self.seven = Value::Int(0);
        self.ints.clear();
        self.strs.clear();
    }

    /// Variable 7, which target "V" animates.
    pub fn set_seven(&mut self, value: Value) {
        self.seven = value;
    }

    /// The variables that count towards [`MAX_ENTRIES`].
    pub fn entries(&self) -> usize {
        self.ints.len() + self.strs.len()
    }

    /// Every variable, 7 first.
    pub fn iter(&self) -> impl Iterator<Item = (VarKey<'_>, &Value)> {
        let seven = std::iter::once((VarKey::Int(ANIM_VAR), &self.seven));
        let ints = self.ints.iter().map(|(&n, v)| (VarKey::Int(n), v));
        let strs = self.strs.iter().map(|(s, v)| (VarKey::Str(s), v));
        seven.chain(ints).chain(strs)
    }

    /// Adds what the variables take to a count of FREEMEM.
    pub fn count(&self, tally: &mut memory::Tally) {
        tally.add(&self.seven);
        self.ints.values().for_each(|v| tally.add(v));
        for (key, v) in &self.strs {
            tally.bytes += entry_bytes(key.len());
            tally.add(v);
        }
    }
}

/// The hash of [`Vars`]: a multiply and a rotate per word, like FxHash.
/// The standard library's SipHash took about a third of an SPVAR call.
/// A program can choose keys that collide. That slows its own SPVAR calls
/// and nothing else.
#[derive(Default)]
pub struct VarHasher(u64);

impl VarHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517C_C1B7_2722_0A95);
    }
}

impl Hasher for VarHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(word));
        }
    }

    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.add(u64::from(n));
    }

    #[inline]
    fn write_u16(&mut self, n: u16) {
        self.add(u64::from(n));
    }

    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.add(u64::from(n));
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }

    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug)]
pub struct Sprite {
    pub used: bool,
    pub shown: bool,
    /// The template number SPCHR() reports, if set from one.
    pub def: i32,
    pub page: i32,
    pub u: i32,
    pub v: i32,
    pub w: i32,
    pub h: i32,
    pub attr: i32,
    pub home: (f64, f64),
    pub pos: (f64, f64),
    /// Smaller is nearer the front: -4095 to 4095.
    pub z: i32,
    /// Degrees, clockwise. Rotation and scale are kept in single
    /// precision; see [`single`].
    pub rot: f64,
    pub scale: (f64, f64),
    pub color: u32,
    pub layer: i32,
    pub vars: Vars,
    /// Animations playing, by [`anim::Target`].
    pub anims: [Option<Box<Track>>; anim::TARGETS],
    /// SPSTOP pauses the animations until SPSTART.
    pub anim_stopped: bool,
    /// SPCOL's settings; sprites without them never collide.
    pub col: Option<Collision>,
    /// SPCOLVEC's movement, or `None` to use `anim_move`.
    pub col_vel: Option<(f64, f64)>,
    /// The movement an XY slide gave the sprite in the last frame.
    pub anim_move: (f64, f64),
    /// SPLINK's parent; position and Z are then relative to it.
    pub parent: Option<usize>,
    pub link_flags: i32,
    /// Cleared on the next frame, because its parent was cleared.
    pub clear_pending: bool,
    /// SPFUNC's callback for CALL SPRITE: a `"@label"` or a DEF name.
    pub func: Option<Vec<u16>>,
}

/// Rounds `v` to single precision, which SmileBASIC 4 keeps a sprite's
/// rotation and scale in, so that `SPROT 0,-3.3` reads back -3.29999995.
pub fn single(v: f64) -> f64 {
    f64::from(v as f32)
}

/// Where and how a sprite shows once its links are followed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub pos: (f64, f64),
    pub z: i32,
    pub rot: f64,
    pub scale: (f64, f64),
    pub color: u32,
    pub shown: bool,
    pub layer: i32,
}

impl Pose {
    /// A sprite's own settings, as if it had no parent.
    pub fn of(s: &Sprite) -> Pose {
        Pose {
            pos: s.pos,
            z: s.z,
            rot: s.rot,
            scale: s.scale,
            color: s.color,
            shown: s.shown,
            layer: s.layer,
        }
    }
}

/// Everything about a sprite that its drawing depends on, to tell whether a
/// command changed how it shows.
#[derive(Clone, Copy, PartialEq)]
pub struct Appearance {
    used: bool,
    shown: bool,
    image: (i32, i32, i32, i32, i32, i32),
    home: (f64, f64),
    pos: (f64, f64),
    z: i32,
    rot: f64,
    scale: (f64, f64),
    color: u32,
    layer: i32,
    link: (Option<usize>, i32),
}

impl Sprite {
    pub fn appearance(&self) -> Appearance {
        Appearance {
            used: self.used,
            shown: self.shown,
            image: (self.page, self.u, self.v, self.w, self.h, self.attr),
            home: self.home,
            pos: self.pos,
            z: self.z,
            rot: self.rot,
            scale: self.scale,
            color: self.color,
            layer: self.layer,
            link: (self.parent, self.link_flags),
        }
    }

    fn unused() -> Sprite {
        Sprite {
            used: false,
            shown: false,
            def: 0,
            page: DEFAULT_PAGE,
            u: 0,
            v: 0,
            w: 0,
            h: 0,
            attr: 0,
            home: (0.0, 0.0),
            pos: (0.0, 0.0),
            z: 0,
            rot: 0.0,
            scale: (1.0, 1.0),
            color: 0xFFFF_FFFF,
            layer: 0,
            vars: Vars::default(),
            anims: Default::default(),
            anim_stopped: false,
            col: None,
            col_vel: None,
            anim_move: (0.0, 0.0),
            parent: None,
            link_flags: 0,
            clear_pending: false,
            func: None,
        }
    }

    /// Takes the image, home point and attributes of a template.
    pub fn set_def(&mut self, n: i32, def: &SpriteDef) {
        self.def = n;
        (self.u, self.v, self.w, self.h) = (def.u, def.v, def.w, def.h);
        self.home = (f64::from(def.hx), f64::from(def.hy));
        self.attr = def.attr;
    }
}

pub struct Sprites {
    /// Private, so that [`Sprites::boxes`] is notified of every change.
    list: Vec<Sprite>,
    /// Whether SPLINK has been used. Most programs never use it, and looking
    /// for a sprite's children goes through all sprites.
    pub linked: bool,
    /// Sprites SPLINK has made parents since SPCLR last cleared them, the
    /// only ones that can have children, one bit each.
    parents: [u64; SPRITES / 64],
    pub defs: Vec<SpriteDef>,
    /// The definitions that SPDEF without arguments restores.
    default_defs: Vec<SpriteDef>,
    /// SPPAGE and SPLAYER for sprites created from now on.
    pub new_page: i32,
    pub new_layer: i32,
    /// ANIMDEF definitions.
    pub anim_defs: Vec<Option<Anim>>,
    /// The search that SPHITSP() and SPHITRC() without arguments continue.
    pub hit_sp: Option<Search>,
    pub hit_rc: Option<Search>,
    /// The details that SPHITINFO reports.
    pub hit_info: HitInfo,
    /// A bit for each sprite that may have SPCOL's settings. Most have none,
    /// and a search would otherwise go through all sprites.
    may_collide: [u64; SPRITES / 64],
    /// The part of each sprite that a search needs, side by side: going through
    /// whole sprites reads memory that does not fit in the cache of a small
    /// machine. Empty until the first search. A sprite that cannot be hit has
    /// a mask of 0. A sprite with a parent is in `has_parent`, because its
    /// parent moves it too.
    boxes: Vec<Body>,
    has_parent: [u64; SPRITES / 64],
    /// A bit for each sprite whose box may be out of date, and whether any is
    /// set. The next search brings those boxes up to date.
    stale: [u64; SPRITES / 64],
    any_stale: bool,
    /// A bit for each sprite that may be in use. When most sprites are free,
    /// walking the list needlessly reads memory that does not fit in the cache
    /// of a small machine.
    in_use: [u64; SPRITES / 64],
}

impl Default for Sprites {
    fn default() -> Self {
        Sprites::new(grid_defs())
    }
}

impl Sprites {
    /// The definitions that ACLS and SPDEF with no arguments go back to.
    pub(crate) fn default_defs(&self) -> &[SpriteDef] {
        &self.default_defs
    }

    /// All the sprites, to read.
    pub fn list(&self) -> &[Sprite] {
        &self.list
    }

    /// A sprite, to change.
    #[inline]
    pub fn sprite_mut(&mut self, id: usize) -> &mut Sprite {
        self.mark_stale(id);
        &mut self.list[id]
    }

    /// A sprite's variables, which the screen does not show.
    #[inline]
    pub fn vars_mut(&mut self, id: usize) -> &mut Vars {
        &mut self.list[id].vars
    }

    /// A sprite to change, with SPDEF's definitions to read.
    pub fn sprite_and_defs(&mut self, id: usize) -> (&mut Sprite, &[SpriteDef]) {
        self.mark_stale(id);
        (&mut self.list[id], &self.defs)
    }

    /// All the sprites, to change.
    pub fn list_mut(&mut self) -> &mut [Sprite] {
        self.all_stale();
        &mut self.list
    }

    #[inline]
    fn mark_stale(&mut self, id: usize) {
        self.stale[id / 64] |= 1 << (id % 64);
        self.any_stale = true;
    }

    fn all_stale(&mut self) {
        self.stale = [!0; SPRITES / 64];
        self.any_stale = true;
    }

    /// Brings [`Sprites::boxes`] up to date.
    fn refresh_boxes(&mut self) {
        if self.boxes.is_empty() {
            const NO_BOX: Body = Body {
                rect: [0.0; 4],
                pos: (0.0, 0.0),
                vel: (0.0, 0.0),
                mask: 0,
            };
            self.boxes = vec![NO_BOX; SPRITES];
            self.all_stale();
        }
        if !std::mem::take(&mut self.any_stale) {
            return;
        }
        for w in 0..SPRITES / 64 {
            let mut bits = std::mem::take(&mut self.stale[w]);
            while bits != 0 {
                let id = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let s = &self.list[id];
                let bit = 1 << (id % 64);
                if s.parent.is_some() {
                    self.has_parent[w] |= bit;
                } else {
                    self.has_parent[w] &= !bit;
                }
                self.boxes[id].mask = 0;
                if let Some(c) = s.col.as_ref().filter(|_| s.used && s.shown) {
                    let vel = s.col_vel.unwrap_or(s.anim_move);
                    self.boxes[id] = Body::sprite(c, s.pos, s.scale, vel);
                }
            }
        }
    }

    pub fn new(defs: Vec<SpriteDef>) -> Sprites {
        let mut s = Sprites {
            list: vec![Sprite::unused(); SPRITES],
            linked: false,
            parents: [0; SPRITES / 64],
            defs: defs.clone(),
            default_defs: defs,
            new_page: DEFAULT_PAGE,
            new_layer: 0,
            anim_defs: vec![None; anim::DEFINITIONS],
            hit_sp: None,
            hit_rc: None,
            hit_info: HitInfo::default(),
            may_collide: [0; SPRITES / 64],
            boxes: Vec::new(),
            has_parent: [0; SPRITES / 64],
            stale: [0; SPRITES / 64],
            any_stale: false,
            in_use: [0; SPRITES / 64],
        };
        s.reset_gsprite((400, 240));
        s
    }

    /// Sprite 4095 shows the top-left `w` x `h` of GRP0 behind everything
    /// else, on the layer `SPLAYER` gives new sprites.
    pub fn reset_gsprite(&mut self, (w, h): (u32, u32)) {
        let layer = self.new_layer;
        self.no_collision(GSPRITE);
        self.mark_stale(GSPRITE);
        let g = &mut self.list[GSPRITE];
        *g = Sprite::unused();
        (g.used, g.shown, g.page, g.layer) = (true, true, 0, layer);
        self.in_use[GSPRITE / 64] |= 1 << (GSPRITE % 64);
        (g.w, g.h) = (w as i32, h as i32);
        g.z = 4095;
    }

    /// ACLS: every sprite cleared but `#GSPRITE`, which the caller resets,
    /// and the templates and animations unless kept.
    pub fn reset(&mut self, keep_defs: bool, keep_anims: bool) {
        self.clear_all();
        (self.new_page, self.new_layer) = (DEFAULT_PAGE, 0);
        (self.hit_sp, self.hit_rc) = (None, None);
        if !keep_defs {
            self.reset_defs();
        }
        if !keep_anims {
            self.anim_defs = vec![None; anim::DEFINITIONS];
        }
    }

    /// Clears every sprite's variables, the same as starting a program does.
    pub fn clear_vars(&mut self) {
        for s in &mut self.list {
            s.vars.clear();
        }
    }

    /// SPDEF without arguments.
    pub fn reset_defs(&mut self) {
        self.defs.clone_from(&self.default_defs);
    }

    /// SPSET: a fresh sprite with the current SPPAGE and SPLAYER.
    pub fn create(&mut self, id: usize, shown: bool) -> &mut Sprite {
        self.no_collision(id);
        self.mark_stale(id);
        let s = &mut self.list[id];
        *s = Sprite::unused();
        (s.used, s.shown) = (true, shown);
        (s.page, s.layer) = (self.new_page, self.new_layer);
        self.in_use[id / 64] |= 1 << (id % 64);
        s
    }

    /// SPCLR of one sprite. Children that follow its display are cleared a
    /// frame later. The others are unlinked and stay where they show (checked
    /// on hardware for the position).
    // Z also becomes absolute.
    pub fn clear(&mut self, id: usize) {
        let (word, bit) = (id / 64, 1 << (id % 64));
        if self.parents[word] & bit != 0 {
            self.parents[word] &= !bit;
            for child in self.children(id).collect::<Vec<_>>() {
                self.unlink(child);
            }
        }
        self.no_collision(id);
        self.mark_stale(id);
        self.list[id] = Sprite::unused();
        self.in_use[id / 64] &= !(1 << (id % 64));
    }

    /// The sprites that may be in use, in order: all those that are.
    pub fn maybe_used(&self) -> impl Iterator<Item = usize> + use<> {
        let words = self.in_use;
        words.into_iter().enumerate().flat_map(|(w, mut bits)| {
            std::iter::from_fn(move || {
                let bit = (bits != 0).then(|| bits.trailing_zeros() as usize)?;
                bits &= bits - 1;
                Some(w * 64 + bit)
            })
        })
    }

    /// SPCOL's settings of a sprite.
    pub fn set_collision(&mut self, id: usize, col: Collision) {
        self.mark_stale(id);
        self.list[id].col = Some(col);
        self.may_collide[id / 64] |= 1 << (id % 64);
    }

    fn no_collision(&mut self, id: usize) {
        self.may_collide[id / 64] &= !(1 << (id % 64));
    }

    /// SPLINK: `child` follows `parent` as `flags` say.
    pub fn link(&mut self, child: usize, parent: usize, flags: i32) {
        self.linked = true;
        self.parents[parent / 64] |= 1 << (parent % 64);
        let s = self.sprite_mut(child);
        (s.parent, s.link_flags) = (Some(parent), flags);
    }

    /// Takes a sprite off its parent, keeping where it shows.
    fn unlink(&mut self, id: usize) {
        let pose = self.pose(id);
        self.mark_stale(id);
        let s = &mut self.list[id];
        if s.parent.take().is_some() {
            (s.pos, s.z) = (pose.pos, pose.z);
            s.clear_pending |= s.link_flags & link::SHOWN != 0;
        }
    }

    /// SPCLR without arguments: every sprite but `#GSPRITE`.
    pub fn clear_all(&mut self) {
        self.all_stale();
        for s in &mut self.list[..GSPRITE] {
            *s = Sprite::unused();
        }
        self.may_collide = [0; SPRITES / 64];
        self.in_use = [0; SPRITES / 64];
        self.in_use[GSPRITE / 64] |= 1 << (GSPRITE % 64);
        if self.list[GSPRITE].col.is_some() {
            self.may_collide[GSPRITE / 64] |= 1 << (GSPRITE % 64);
        }
        self.unlink(GSPRITE);
    }

    /// Whether `ancestor` is `id` or one of its parents.
    pub fn descends_from(&self, id: usize, ancestor: usize) -> bool {
        let mut at = Some(id);
        while let Some(i) = at {
            if i == ancestor {
                return true;
            }
            at = self.list[i].parent;
        }
        false
    }

    /// The children of `id`, in id order.
    // SPLINK(n,1) and SPLINK(n,2) go through children by id.
    pub fn children(&self, id: usize) -> impl Iterator<Item = usize> + '_ {
        (0..SPRITES).filter(move |&i| self.list[i].used && self.list[i].parent == Some(id))
    }

    /// A sprite's pose with its parents' poses applied.
    // An inherited rotation or scale also turns or scales the child's offset
    // from its parent.
    pub fn pose(&self, id: usize) -> Pose {
        let s = &self.list[id];
        let own = Pose::of(s);
        let Some(parent) = s.parent else { return own };
        let p = self.pose(parent);
        let f = s.link_flags;
        let mut pose = own;
        // The offset is in the parent's turned and scaled space, regardless of
        // the flags (checked on hardware). The flags decide whether the
        // child's own image turns and scales too.
        let (dx, dy) = (s.pos.0 * p.scale.0, s.pos.1 * p.scale.1);
        let (sin, cos) = p.rot.to_radians().sin_cos();
        let (dx, dy) = (dx * cos - dy * sin, dx * sin + dy * cos);
        if f & link::SCALE != 0 {
            pose.scale = (own.scale.0 * p.scale.0, own.scale.1 * p.scale.1);
        }
        if f & link::ROTATION != 0 {
            pose.rot += p.rot;
        }
        pose.pos = (p.pos.0 + dx, p.pos.1 + dy);
        pose.z = p.z + own.z;
        if f & link::SHOWN != 0 {
            pose.shown &= p.shown;
        }
        if f & link::COLOR != 0 {
            pose.color = multiply(own.color, p.color);
        }
        if f & link::LAYER != 0 {
            pose.layer = p.layer;
        }
        pose
    }

    /// Plays one frame of every sprite's animations and returns whether
    /// any sprite shows differently. Sprites whose animation asks for it
    /// are cleared when it ends.
    pub fn animate(&mut self) -> bool {
        let mut moved = false;
        for id in self.maybe_used() {
            if self.list[id].clear_pending {
                self.clear(id);
                moved = true;
            }
        }
        for id in self.maybe_used() {
            let s = &self.list[id];
            if s.anim_move != (0.0, 0.0) || s.anims.iter().any(Option::is_some) {
                self.mark_stale(id);
            }
            let s = &mut self.list[id];
            if !s.used || s.anim_stopped {
                s.anim_move = (0.0, 0.0);
                continue;
            }
            if s.anims.iter().all(Option::is_none) {
                s.anim_move = (0.0, 0.0);
                continue;
            }
            let shown_as = s.appearance();
            let mut tracks = std::mem::take(&mut s.anims);
            let mut delete = false;
            let before = s.pos;
            s.anim_move = (0.0, 0.0);
            for (i, slot) in tracks.iter_mut().enumerate() {
                let Some(track) = slot else { continue };
                let going = track.step(&mut WithDefs::new(s, &self.defs));
                if i == Target::Xy.index() && track.slid() {
                    s.anim_move = (s.pos.0 - before.0, s.pos.1 - before.1);
                }
                if !going {
                    delete |= track.mode().delete;
                    *slot = None;
                }
            }
            s.anims = tracks;
            moved |= s.appearance() != shown_as;
            if delete {
                // #GSPRITE is cleared like any other.
                self.clear(id);
                moved = true;
            }
        }
        moved
    }

    /// The body a sprite collides with, if SPCOL has been set.
    /// Hidden sprites do not collide (checked on hardware).
    // A sprite hidden through its link (SPLINK bit0) counts as hidden.
    pub fn body(&self, id: usize) -> Option<Body> {
        let s = &self.list[id];
        let c = s.col.as_ref().filter(|_| s.used)?;
        let pose = self.pose(id);
        if !pose.shown {
            return None;
        }
        Some(Body::sprite(
            c,
            pose.pos,
            pose.scale,
            s.col_vel.unwrap_or(s.anim_move),
        ))
    }

    /// The next sprite `search` hits, noting the details for SPHITINFO.
    pub fn next_hit(&mut self, search: &mut Search) -> Option<usize> {
        self.refresh_boxes();
        while search.rest.start < search.rest.end {
            let from = search.rest.start;
            let bits = self.may_collide[from / 64] >> (from % 64);
            if bits == 0 {
                search.rest.start = (from / 64 + 1) * 64;
                continue;
            }
            let id = from + bits.trailing_zeros() as usize;
            if id >= search.rest.end {
                search.rest.start = search.rest.end;
                break;
            }
            search.rest.start = id + 1;
            if Some(id) == search.skip {
                continue;
            }
            // A sprite needs its pose worked out only if it has a parent.
            if self.has_parent[id / 64] >> (id % 64) & 1 != 0 {
                let s = &self.list[id];
                let hit_by = s
                    .col
                    .is_some_and(|c| s.used && c.mask & search.source.mask != 0);
                if let Some(body) = self.body(id).filter(|_| hit_by)
                    && let Some(t) = crate::graphics::collision::sweep(&search.source, &body)
                {
                    self.hit_info = HitInfo::new(t, &search.source, &body);
                    return Some(id);
                }
                continue;
            }
            let body = &self.boxes[id];
            if body.mask & search.source.mask == 0 {
                continue;
            }
            if let Some(t) = crate::graphics::collision::sweep(&search.source, body) {
                self.hit_info = HitInfo::new(t, &search.source, body);
                return Some(id);
            }
        }
        None
    }

    /// Shown sprites with their poses, back to front: among equal Z,
    /// lower ids are in front.
    pub fn draw_order(&self) -> Vec<(usize, Pose)> {
        let mut shown: Vec<(usize, Pose)> = (0..SPRITES)
            .filter(|&i| self.list[i].used)
            .map(|i| (i, self.pose(i)))
            .filter(|(_, pose)| pose.shown)
            .collect();
        shown.sort_by_key(|&(i, pose)| (std::cmp::Reverse(pose.z), std::cmp::Reverse(i)));
        shown
    }
}

/// The page pixel a sprite shows at `(x, y)` of its own rectangle (before
/// rotation and flipping). GRP-1 is white everywhere; pixels off a page are
/// transparent.
pub fn sample(grp: &Graphics, page: i32, x: i32, y: i32) -> u32 {
    let Ok(p) = usize::try_from(page) else {
        return 0xFFFF_FFFF;
    };
    if p >= PAGES {
        return 0;
    }
    if grp.sample[p] == 1 {
        grp.pixel(p, x.rem_euclid(GRP_SIZE), y.rem_euclid(GRP_SIZE))
    } else {
        grp.pixel(p, x, y)
    }
}

/// Draws one sprite over the frame, as if it had no parent or layer.
pub fn draw(s: &Sprite, grp: &Graphics, fb: &mut Framebuffer) {
    let item = SpriteItem::new(s, &Pose::of(s), &Affine::IDENTITY, grp);
    raster::sprite::draw(&item, grp, fb, None, None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::Blend;
    use crate::graphics::compose::Paint;

    const RED: u32 = 0xFFFF_0000;
    const BLUE: u32 = 0xFF00_00FF;
    /// The starting color of a new frame.
    const BLACK: u32 = 0xFF00_0000;

    /// GRP4 with a 2x2 image at (0,0): red on the left column, blue on the
    /// right.
    fn page() -> Graphics {
        let mut g = Graphics {
            target: 4,
            ..Default::default()
        };
        g.fill(0, 0, 0, 1, RED, Blend::Normal);
        g.fill(1, 0, 1, 1, BLUE, Blend::Normal);
        g
    }

    fn sprite(attr: i32) -> Sprite {
        let mut s = Sprite::unused();
        (s.used, s.shown, s.w, s.h, s.attr) = (true, true, 2, 2, attr);
        s.pos = (4.0, 4.0);
        s
    }

    fn row(fb: &Framebuffer, y: u32, x: std::ops::Range<u32>) -> Vec<u32> {
        x.map(|x| fb.get(x, y).unwrap()).collect()
    }

    /// Drawing a large sprite piece by piece gives the same frame as
    /// drawing its image as small sprites, which go pixel by pixel.
    #[test]
    fn large_sprites_draw_as_small_ones() {
        let mut g = Graphics {
            target: 0,
            ..Default::default()
        };
        let mut seed = 0x1357_9BDF_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        // Mostly clear, with some opaque, some partly clear and some
        // clear but colored pixels, and an opaque block.
        for _ in 0..300 {
            let (x, y) = ((next() % 120) as i32, (next() % 80) as i32);
            let color = match next() % 3 {
                0 => next() | 0xFF00_0000,
                1 => next(),
                _ => next() & 0x00FF_FFFF,
            };
            g.pset(x, y, color, Blend::Normal);
        }
        g.fill(70, 20, 109, 39, 0xFF33_6699, Blend::Normal);
        for (scale, color, attr) in [
            (1.0, 0xFFFF_FFFF, 0),
            (1.0, 0x80FF_FFFF, attr::ADD),
            (1.0, 0xFF80_C040, 0),
            (2.0, 0xFFFF_FFFF, 0),
            (2.0, 0xC0FF_80FF, attr::ADD),
        ] {
            let at = |u: i32, v: i32, w: i32, h: i32| {
                let mut s = Sprite::unused();
                (s.used, s.shown, s.page, s.attr, s.color) = (true, true, 0, attr, color);
                (s.u, s.v, s.w, s.h) = (u, v, w, h);
                s.scale = (scale, scale);
                s.pos = (3.0 + f64::from(u) * scale, 5.0 + f64::from(v) * scale);
                s
            };
            let mut whole = Framebuffer::new(320, 200);
            draw(&at(0, 0, 120, 80), &g, &mut whole);
            let mut tiles = Framebuffer::new(320, 200);
            for v in (0..80).step_by(20) {
                for u in (0..120).step_by(20) {
                    draw(&at(u, v, 20, 20), &g, &mut tiles);
                }
            }
            assert!(
                whole.pixels() == tiles.pixels(),
                "scale {scale} color {color:08X}"
            );
        }
    }

    #[test]
    fn draws_at_its_position() {
        let mut fb = Framebuffer::new(16, 16);
        draw(&sprite(0), &page(), &mut fb);
        assert_eq!(row(&fb, 4, 3..7), [BLACK, RED, BLUE, BLACK]);
        assert_eq!(fb.get(4, 6), Some(BLACK), "two rows only");
    }

    #[test]
    fn flips_turns_and_scale() {
        let mut fb = Framebuffer::new(16, 16);
        draw(&sprite(attr::REVH), &page(), &mut fb);
        assert_eq!(row(&fb, 4, 4..6), [BLUE, RED]);
        // A quarter turn clockwise puts the left column on top.
        let mut fb = Framebuffer::new(16, 16);
        draw(&sprite(1), &page(), &mut fb);
        assert_eq!(row(&fb, 4, 4..6), [RED, RED]);
        assert_eq!(row(&fb, 5, 4..6), [BLUE, BLUE]);
        let mut s = sprite(0);
        s.scale = (2.0, 1.0);
        let mut fb = Framebuffer::new(16, 16);
        draw(&s, &page(), &mut fb);
        assert_eq!(row(&fb, 4, 4..8), [RED, RED, BLUE, BLUE]);
    }

    #[test]
    fn rotation_turns_around_home() {
        let mut s = sprite(0);
        s.home = (1.0, 1.0);
        s.rot = 180.0;
        let mut fb = Framebuffer::new(16, 16);
        draw(&s, &page(), &mut fb);
        // Turned half around the point (4,4): blue now left of red.
        assert_eq!(row(&fb, 3, 3..5), [BLUE, RED]);
    }

    #[test]
    fn every_way_of_drawing_paints_each_pixel_once() {
        use crate::graphics::compose::{Lit, Over3};
        let mut g = Graphics {
            target: 0,
            ..Default::default()
        };
        let mut next = {
            let mut seed = 0x0BAD_F00D_u32;
            move || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed
            }
        };
        for y in 0..80 {
            for x in 0..120 {
                let c = match next() % 4 {
                    0 => 0,
                    1 => next() | 0xFF00_0000,
                    _ => next(),
                };
                g.pset(x, y, c, Blend::Normal);
            }
        }
        // Repeats, so that scaled up neighbors show the same pixel.
        g.fill(10, 10, 40, 30, 0x80C0_4020, Blend::Normal);
        let mut under = Framebuffer::new(320, 200);
        for p in under.pixels_mut() {
            *p = next() | 0xFF00_0000;
        }
        for (w, h) in [(120, 80), (20, 20)] {
            for scale in [1, 2] {
                for color in [0xFFFF_FFFF, 0x80FF_FFFF, 0xFF80_C040, 0x7F12_C0FE] {
                    for add in [0, attr::ADD] {
                        let mut s = Sprite::unused();
                        (s.used, s.shown, s.page, s.attr, s.color) = (true, true, 0, add, color);
                        (s.w, s.h, s.pos) = (w, h, (3.0, 5.0));
                        s.scale = (f64::from(scale), f64::from(scale));
                        let mut fb = under.clone();
                        draw(&s, &g, &mut fb);
                        for (i, (&got, &d)) in fb.pixels().iter().zip(under.pixels()).enumerate() {
                            let (x, y) = ((i % 320) as i32 - 3, (i / 320) as i32 - 5);
                            let inside = (0..w * scale).contains(&x) && (0..h * scale).contains(&y);
                            let p = match inside {
                                true => g.pixel(0, x / scale, y / scale),
                                false => 0,
                            };
                            let expected = match (p >> 24, add) {
                                (0, _) => d,
                                (_, 0) => Over3::new(p, color).put(d),
                                _ => Lit::tinted(p, color).put(d),
                            };
                            assert_eq!(
                                got, expected,
                                "{w}x{h} x{scale} {color:08X} {add} at {x},{y}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn color_and_additive_blending() {
        let mut s = sprite(attr::ADD);
        s.color = 0xFF00_FFFF;
        let mut fb = Framebuffer::new(16, 16);
        fb.clear(0xFF10_1010);
        draw(&s, &page(), &mut fb);
        // Red times cyan is black, which adds nothing.
        assert_eq!(fb.get(4, 4), Some(0xFF10_1010));
        assert_eq!(fb.get(5, 4), Some(0xFF10_10FF));
    }

    #[test]
    fn default_table_is_checked() {
        let table: Vec<u8> = (0..DEFS as u16)
            .flat_map(|n| [n % 128 * 16, n / 128 * 16, 16, 16, 0, 0, 0])
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(defs_from_bytes(&table), Some(grid_defs()));
        let mut bad = table.clone();
        bad[2] = 0xFF; // U far off the page
        bad[3] = 0xFF;
        assert_eq!(defs_from_bytes(&bad), None);
    }

    #[test]
    fn spclr_keeps_the_graphic_sprite() {
        let mut s = Sprites::default();
        s.create(3, true);
        s.clear_all();
        assert!(!s.list[3].used);
        assert!(s.list[GSPRITE].used);
        assert_eq!(s.draw_order()[0].0, GSPRITE);
    }

    fn colliding(s: &mut Sprites, id: usize) {
        s.create(id, true);
        s.set_collision(
            id,
            Collision {
                x: 0,
                y: 0,
                w: 16,
                h: 16,
                scale: false,
                mask: u32::MAX,
            },
        );
    }

    fn hits(s: &mut Sprites, first: usize, last: usize, skip: Option<usize>) -> Vec<usize> {
        let source = Body::rect(0.0, 0.0, 16.0, 16.0, (0.0, 0.0), u32::MAX);
        let mut search = Search::new(source, first, last, skip);
        std::iter::from_fn(|| s.next_hit(&mut search)).collect()
    }

    #[test]
    fn search_finds_hits_upwards_across_the_bit_words() {
        let mut s = Sprites::default();
        for id in [0, 1, 63, 64, 65, 127, 128, 1000, 4094, GSPRITE] {
            colliding(&mut s, id);
        }
        let all = vec![0, 1, 63, 64, 65, 127, 128, 1000, 4094, GSPRITE];
        assert_eq!(hits(&mut s, 0, GSPRITE, None), all);
        assert_eq!(hits(&mut s, GSPRITE, 0, None), all);
        assert_eq!(hits(&mut s, 63, 64, None), [63, 64]);
        assert_eq!(hits(&mut s, 2, 62, None), [0usize; 0]);
        assert_eq!(hits(&mut s, 64, 64, None), [64]);
        assert_eq!(hits(&mut s, 64, 127, Some(65)), [64, 127]);
        // The range ends inside a word with more hits after it.
        assert_eq!(hits(&mut s, 0, 1, None), [0, 1]);
        assert_eq!(hits(&mut s, 1000, 4094, None), [1000, 4094]);
    }

    #[test]
    fn search_sees_what_changed_while_it_went_on() {
        let mut s = Sprites::default();
        for id in [1, 2, 3] {
            colliding(&mut s, id);
        }
        let source = Body::rect(0.0, 0.0, 16.0, 16.0, (0.0, 0.0), u32::MAX);
        let mut search = Search::new(source, 0, 100, None);
        assert_eq!(s.next_hit(&mut search), Some(1));
        s.clear(2);
        colliding(&mut s, 70);
        assert_eq!(s.next_hit(&mut search), Some(3));
        assert_eq!(s.next_hit(&mut search), Some(70));
        assert_eq!(s.next_hit(&mut search), None);
    }

    #[test]
    fn sprites_stop_colliding_when_cleared_or_set_again() {
        let mut s = Sprites::default();
        for id in [1, 2, 3, GSPRITE] {
            colliding(&mut s, id);
        }
        s.clear(1);
        s.create(2, true);
        assert_eq!(hits(&mut s, 0, GSPRITE, None), [3, GSPRITE]);
        s.clear_all();
        assert_eq!(hits(&mut s, 0, GSPRITE, None), [GSPRITE]);
        s.reset_gsprite((16, 16));
        assert_eq!(hits(&mut s, 0, GSPRITE, None), [0usize; 0]);
    }

    /// A search skips making a pose where there is no parent to follow.
    #[test]
    fn search_gives_the_same_body_as_a_sprites_pose() {
        let mut s = Sprites::default();
        colliding(&mut s, 5);
        s.sprite_mut(5).pos = (2.5, 3.0);
        s.sprite_mut(5).scale = (2.0, 2.0);
        s.sprite_mut(5).col_vel = Some((1.0, 0.0));
        let source = Body::rect(0.0, 0.0, 4.0, 4.0, (-1.0, 0.0), u32::MAX);
        let mut search = Search::new(source, 0, 10, None);
        assert_eq!(s.next_hit(&mut search), Some(5));
        let body = s.body(5).unwrap();
        assert_eq!(s.hit_info, HitInfo::new(0.0, &source, &body));

        s.sprite_mut(5).shown = false;
        assert_eq!(hits(&mut s, 0, 10, None), [0usize; 0]);
        s.sprite_mut(5).shown = true;
        let col = s.list[5].col.unwrap();
        s.sprite_mut(5).col = Some(Collision { mask: 0, ..col });
        assert_eq!(hits(&mut s, 0, 10, None), [0usize; 0]);
    }

    /// A search done by going through whole sprites, for comparison.
    fn searched_by_hand(s: &Sprites, source: &Body) -> Vec<usize> {
        (0..SPRITES)
            .filter(|&id| {
                let sprite = &s.list[id];
                sprite.col.is_some_and(|c| c.mask & source.mask != 0)
                    && s.body(id).is_some_and(|body| {
                        crate::graphics::collision::sweep(source, &body).is_some()
                    })
            })
            .collect()
    }

    #[test]
    fn a_search_sees_what_changed_since_the_last() {
        let mut s = Sprites::default();
        let mut seed = 0x1357_9BDFu32;
        let mut next = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        for id in 0..100 {
            colliding(&mut s, id);
        }
        let source = Body::rect(0.0, 0.0, 200.0, 200.0, (0.0, 0.0), 1);
        for round in 0..3000 {
            let id = next(100) as usize;
            let (x, y) = (next(400) as f64, next(400) as f64);
            match next(11) {
                0 => s.sprite_mut(id).pos = (x, y),
                1 => s.sprite_mut(id).scale = (0.5 + x / 100.0, 0.5 + y / 100.0),
                2 => s.sprite_mut(id).shown = false,
                3 => s.sprite_mut(id).shown = true,
                4 => s.clear(id),
                5 => {
                    colliding(&mut s, id);
                    s.sprite_mut(id).pos = (x, y);
                }
                6 => s.sprite_mut(id).col_vel = Some((x - 200.0, y - 200.0)),
                7 if s.list[id].col.is_some() => {
                    let mask = next(4);
                    let col = s.list[id].col.unwrap();
                    s.set_collision(id, Collision { mask, ..col });
                }
                8 if id > 0 && s.list[id].used => {
                    // A parent moves a sprite with no change to the sprite.
                    let parent = next(id as u32) as usize;
                    if s.list[parent].used {
                        let flags = s.list[id].link_flags;
                        s.link(id, parent, flags);
                    }
                }
                9 => {
                    s.list_mut()[id].pos = (x, y);
                }
                10 if round % 500 == 0 => s.clear_all(),
                _ => {}
            }
            if round % 3 == 0 {
                let want = searched_by_hand(&s, &source);
                let mut search = Search::new(source, 0, SPRITES - 1, None);
                let got: Vec<usize> = std::iter::from_fn(|| s.next_hit(&mut search)).collect();
                assert_eq!(got, want, "round {round}");
            }
        }
    }

    #[test]
    fn changes_during_a_search_count_for_the_rest_of_it() {
        let mut s = Sprites::default();
        for id in 0..10 {
            colliding(&mut s, id);
        }
        let source = Body::rect(0.0, 0.0, 100.0, 100.0, (0.0, 0.0), u32::MAX);
        let mut search = Search::new(source, 0, 9, None);
        assert_eq!(s.next_hit(&mut search), Some(0));
        s.sprite_mut(1).pos = (500.0, 500.0);
        s.clear(2);
        assert_eq!(s.next_hit(&mut search), Some(3));
        // Sprites the search has already passed are not searched again.
        s.sprite_mut(0).pos = (1.0, 1.0);
        s.sprite_mut(4).shown = false;
        assert_eq!(s.next_hit(&mut search), Some(5));
    }
}
