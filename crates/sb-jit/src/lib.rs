//! Native code for regions of the interpreter's fused entries.
//!
//! This crate has no knowledge of SmileBASIC. It takes a [`Region`] and
//! compiles it with Cranelift into one function. A region holds entries, each
//! standing for some instructions of the program and made of three-address
//! [`Step`]s on numbered places in two tables of values. The caller (sb-core's
//! `jit` module) says how a value is laid out ([`Layout`]) and what each entry
//! does. Only the caller holds the language's rules, and it checks the native
//! code against them in tests.
//!
//! The function runs entries until one of these, and then returns:
//!
//! - the next entry is not in the region, or costs more than the budget
//!   left, or is one that declines its work: [`EXIT`], with `pc` the next
//!   entry's address;
//! - a step cannot do its work (a value that is not a number, an integer
//!   that overflows into a real where the step leaves that to the
//!   interpreter, a string in the place a number is written to): [`FAIL`],
//!   with `pc` and `left` set to the values the interpreter continues
//!   from, the same values the interpreter's own fused code would give.
//!
//! Native code reads and writes only places below [`Code::need`] of each
//! table. The caller must hand it tables at least that long, and nothing
//! else may use them while the code runs.
//!
//! The only calls it makes are the [`Step::Call`]s of its region and the
//! region's [`Region::viewer`]: to helpers the caller names by address,
//! which take a pointer to the [`Ctx`], the addresses of places and
//! numbers, and return a status. A status other than [`HELPER_OK`] fails
//! the region. A result is read back from [`Ctx::out`], and only a number
//! is taken. The addresses are constants in the code, which has no
//! relocations.
//!
//! Array elements ([`Step::Load`], [`Step::Store`]) go through [`View`]s:
//! one per place that holds an array, in [`Ctx::views`], filled by the
//! viewer the first time a call of the code uses the place. Every element
//! address comes from one function, which compares the index with the
//! view's length in the generated code first.
//!
//! Values on the interpreter's stack are [`Operand::Stack`] values here,
//! numbers kept in registers. The caller says how deep the stack is at
//! each entry and exit; the code writes the values of the point it returns
//! at to [`Ctx::stack`], and reads them from there when it starts at an
//! entry point other than the first ([`Region::resumes`]).
//!
//! PROTOTYPE LIMITS, each needed by the full version:
//! - executable memory on Linux only ([`exec`]); macOS needs `MAP_JIT` and
//!   `pthread_jit_write_protect_np`, Windows `VirtualAlloc`/`VirtualProtect`;
//! - one mapping per region, never shared, freed with the program;
//! - at most [`MOST_ARGS`] arguments per call;
//! - x86-64 and aarch64 only, which Cranelift's backends cover.

mod codegen;
mod exec;

pub use codegen::{compile, prepare};

/// The memory layout of a value: a tag byte at offset 0, an `i32` at
/// `int_offset` for an integer, an `f64` at `real_offset` for a real.
/// Tags from `first_heap_tag` on own memory that native code cannot drop,
/// so a write over one of them fails instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub size: u32,
    pub int_tag: u8,
    pub real_tag: u8,
    pub first_heap_tag: u8,
    pub int_offset: u32,
    pub real_offset: u32,
}

/// A place in one of the two tables: 0 the globals and constants, 1 the
/// running DEF's variables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub table: u8,
    pub index: u32,
}

/// What a step reads: a place, one of the entry's hidden values, a number
/// the step carries, or the stack value of this number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operand {
    Place(Place),
    Hidden(u8),
    Int(i32),
    Real(f64),
    Stack(u8),
}

/// Where a step's result goes. A hidden value lives only while its entry
/// runs, so native code keeps it in registers. A stack value lives from
/// entry to entry, in registers too, and is always a number: the code hands
/// the ones below the depth of the point it returns at to its caller in
/// [`Ctx::stack`], and takes them from there at the entry it starts at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dest {
    Place(Place),
    Hidden(u8),
    Stack(u8),
}

/// The most stack values: [`Operand::Stack`] and [`Dest::Stack`] name
/// numbers below it, and no depth is above it.
pub const MOST_STACK: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    IntDiv,
    Mod,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    UShr,
    Eq,
    NotEq,
    Less,
    LessEq,
    Greater,
    GreaterEq,
}

impl BinOp {
    pub fn compares(self) -> bool {
        use BinOp as B;
        matches!(
            self,
            B::Eq | B::NotEq | B::Less | B::LessEq | B::Greater | B::GreaterEq
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    /// Wraps on integers.
    Neg,
    /// Integers only.
    Not,
    /// 1 for zero, 0 otherwise.
    LogicalNot,
    /// 0 for zero, 1 otherwise.
    Truthy,
}

/// An argument of a [`Step::Call`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arg {
    /// The address of a place, as a pointer: the helper reads the value
    /// there in the caller's own layout.
    Address(Place),
    /// A number, as two arguments: its tag as a `u32` and its payload as a
    /// `u64`, an integer sign-extended or a real's bits. A value that is
    /// not a number fails before the call.
    Number(Operand),
}

/// The most arguments of a call, besides the [`Ctx`].
pub const MOST_ARGS: usize = 4;

/// The most [`View`]s a region uses.
pub const MOST_VIEWS: usize = 64;

/// The indexes of an element. An index is an integer, or a real above
/// -2147483649 and below 2147483648, truncated toward zero; anything else
/// fails. Taken as an unsigned 32-bit number, one index must be below the
/// array's length; two must be below its rows and its columns, and name
/// the element at `i * cols + j`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Index {
    One(Operand),
    Two(Operand, Operand),
}

/// An array as native code sees it during one call: `ints` `i32`s or
/// `reals` `f64`s at `data` (at most one of the two is not 0), and the
/// rows and columns that two indexes need (0 for an array of another
/// shape). `filled` is set by native code before it calls the viewer.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub data: *mut u8,
    pub ints: u64,
    pub reals: u64,
    pub rows: u64,
    pub cols: u64,
    pub filled: u64,
}

impl View {
    /// A view of no array, which every access misses.
    pub const EMPTY: View = View {
        data: std::ptr::null_mut(),
        ints: 0,
        reals: 0,
        rows: 0,
        cols: 0,
        filled: 0,
    };
}

/// What a jump tests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cond {
    /// `a op b`, a comparison.
    Compare { op: BinOp, a: Operand, b: Operand },
    /// Whether `a` is not zero.
    Truth(Operand),
    /// Whether `value` is within `limit` in the direction of `step`:
    /// `value <= limit` when `step` is 0 or more, `value >= limit`
    /// otherwise. A real `step` is 0 or more by `>=`, so a NaN counts down.
    /// Anything but numbers fails.
    Within {
        value: Operand,
        limit: Operand,
        step: Operand,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Binary {
        op: BinOp,
        a: Operand,
        b: Operand,
        to: Dest,
    },
    Unary {
        op: UnOp,
        a: Operand,
        to: Dest,
    },
    /// A number copied; anything else fails.
    Move {
        from: Operand,
        to: Dest,
    },
    /// To `target` when `cond` is `when`, ending the entry.
    Jump {
        cond: Cond,
        target: u32,
        when: bool,
    },
    /// The statements so far are done: after a later failure, the
    /// interpreter continues from `to`, with `charged` of the entry's cost
    /// spent.
    Commit {
        to: u32,
        charged: u32,
    },
    /// From here on in the entry, the stack is this deep: the depth of
    /// the entry's later ways out, and of a later [`Step::Commit`].
    Depth(u8),
    /// A call of the `extern "C"` function at address `helper`, with a
    /// pointer to the [`Ctx`] and then `args` up to the first `None`,
    /// returning a `u32` status. Any status but [`HELPER_OK`] fails. With
    /// `to`, the number the helper wrote to [`Ctx::out`] goes there; a tag
    /// that is not a number's fails.
    Call {
        helper: usize,
        args: [Option<Arg>; MOST_ARGS],
        to: Option<Dest>,
    },
    /// The element at `index` of the array in place `array`, to `to`: an
    /// integer from an array of `i32`s, a real from one of `f64`s.
    Load {
        array: Place,
        index: Index,
        to: Dest,
    },
    /// `value` into the element at `index` of the array in place `array`.
    /// A value that is not a number fails. An integer goes into an array
    /// of `f64`s converted. A real goes into an array of `i32`s truncated
    /// toward zero when it is from -2147483648 to 2147483647, and fails
    /// otherwise.
    Store {
        array: Place,
        index: Index,
        value: Operand,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// Steps in order, then on to `next` unless one jumps.
    Steps { steps: Vec<Step>, next: u32 },
    /// An integer FOR's NEXT: `var` plus `step_slot`, then `step` and `to`
    /// into their slots, then on to `cont` while within `to`, else `exit`.
    /// Anything but integers fails.
    ForNext {
        var: Place,
        step: Operand,
        step_slot: Place,
        to: Operand,
        to_slot: Place,
        exit: u32,
        cont: u32,
    },
}

/// An entry at address `pc`, costing `len` of the budget. `depth` is the
/// number of stack values when it starts, and when one of its steps fails
/// before a [`Step::Commit`]. An entry that `declines` does not fail: a
/// step that cannot do its work returns [`EXIT`] before the entry, with
/// nothing charged, so its steps must change nothing before the last
/// check.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub pc: u32,
    pub len: u32,
    pub depth: u8,
    pub declines: bool,
    pub body: Body,
}

/// Entries compiled together. The code starts at the first, or at the
/// entry at one of the addresses `resumes` lists: entry point 0 is the
/// first entry, and entry point `i + 1` the one at `resumes[i]`. A jump
/// to an address of another entry goes there directly, and both must
/// agree on the stack's depth. `viewer` is the
/// address of the `extern "C"` function that fills a [`View`], which a
/// region with array elements needs: it takes the [`Ctx`], the address of
/// the place and the view, and returns a status.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Region {
    pub entries: Vec<Entry>,
    pub resumes: Vec<u32>,
    pub viewer: Option<usize>,
}

/// The input and output of native code. `tables` point to the two tables,
/// `pc` is where it stopped, `left` the budget left, `out` holds what a
/// helper gives back, and `views` points to the [`View`]s of the call.
/// `entry` is the entry point to start at. `depth` is the number of stack
/// values in `stack`, from the bottom: going in, the depth of the entry
/// point ([`Code::point`]); coming out, the depth where the code stopped.
#[repr(C)]
#[derive(Debug)]
pub struct Ctx {
    pub tables: [*mut u8; 2],
    pub pc: u64,
    pub left: u64,
    pub out: Number,
    pub views: *mut View,
    pub entry: u32,
    pub depth: u32,
    pub stack: [Number; MOST_STACK],
    /// The code adds 1 each time it is about to fill a view, before it
    /// writes to the view or calls the viewer. While it is 0, every view
    /// is as it was when the call started.
    pub fills: u32,
}

impl Ctx {
    /// A `Ctx` for entry point 0 with no stack values.
    pub fn new(tables: [*mut u8; 2], pc: u64, left: u64, views: *mut View) -> Ctx {
        Ctx {
            tables,
            pc,
            left,
            out: Number::default(),
            views,
            entry: 0,
            depth: 0,
            stack: [Number::default(); MOST_STACK],
            fills: 0,
        }
    }
}

/// A number in the form of [`Arg::Number`]: a tag of the [`Layout`] and the
/// payload, an integer sign-extended or a real's bits.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Number {
    pub tag: u32,
    pub bits: u64,
}

/// The status of a helper that did its work.
pub const HELPER_OK: u32 = 0;

/// [`Code::run`]'s result when it stopped before an entry it does not run.
pub const EXIT: u32 = 0;
/// [`Code::run`]'s result when a step could not do its work.
pub const FAIL: u32 = 1;

/// A compiled region.
pub struct Code {
    mem: exec::Mem,
    need: [usize; 2],
    views: usize,
    /// The place whose array each view describes, in the views' order.
    view_places: Vec<Place>,
    /// The address and depth of each entry point, in order.
    points: Vec<(u32, u8)>,
}

impl Code {
    /// Returns the number of places of each table that the code reads or
    /// writes: one more than the highest index it names.
    pub fn need(&self) -> [usize; 2] {
        self.need
    }

    /// Returns the number of [`View`]s the code uses.
    pub fn views(&self) -> usize {
        self.views
    }

    /// Returns the place whose array each of the [`Code::views`] views
    /// describes, in their order in [`Ctx::views`].
    pub fn view_places(&self) -> &[Place] {
        &self.view_places
    }

    /// Returns the entry point at address `pc`, if the code has one, and
    /// the depth of the stack there.
    pub fn point(&self, pc: u32) -> Option<(u32, u8)> {
        let i = self.points.iter().position(|p| p.0 == pc)?;
        Some((u32::try_from(i).ok()?, self.points[i].1))
    }

    /// Bytes of machine code.
    pub fn size(&self) -> usize {
        self.mem.len()
    }

    /// Runs the code from entry point `ctx.entry`, with `ctx.left` of the
    /// budget. An entry point the code does not have returns [`EXIT`] with
    /// `ctx` unchanged.
    ///
    /// # Safety
    ///
    /// `ctx.tables[t]` must point to at least `need()[t]` values laid out
    /// as the [`Layout`] the code was compiled with said, valid to read and
    /// write and used by nothing else until this returns, but by the
    /// helpers. The `helper` of each [`Step::Call`] of the region must be
    /// the address of an `extern "C"` function that takes the arguments the
    /// call passes, returns a `u32`, does not unwind, and is safe to call
    /// with them: it may read and write `ctx` and the places it is given.
    ///
    /// `ctx.views` must point to at least `views()` [`View`]s, valid to
    /// read and write and used by nothing but the code and the viewer
    /// until this returns. Each must equal [`View::EMPTY`], or be what the
    /// viewer would make of the place [`Code::view_places`] names for it,
    /// with `filled` set: valid as the viewer's views must be.
    /// `ctx.stack` must hold a number, with the tag of an integer or a
    /// real, in each of the first `depth` places that [`Code::point`]
    /// gives for `ctx.entry`.
    ///
    /// The region's viewer
    /// must be such a function too, taking the `Ctx`, a place and a view;
    /// each view it fills must have `ints` valid `i32`s or `reals` valid
    /// `f64`s at `data`, which stay valid to read and write, and are used
    /// by nothing else, until this returns.
    pub unsafe fn run(&self, ctx: &mut Ctx) -> u32 {
        // SAFETY: the memory holds a function compiled for this machine's
        // C calling convention with this signature (`codegen::compile`), and
        // it stays mapped while `self` lives. The caller must vouch for the
        // memory the function touches and the helpers it calls, as above.
        unsafe { (self.mem.entry())(ctx) }
    }
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Code({} bytes, need {:?})", self.size(), self.need)
    }
}

/// Whether this build can make native code at all.
pub const SUPPORTED: bool = cfg!(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
));
