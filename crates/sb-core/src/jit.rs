//! Native code for the fused entries, with the `jit` feature (off by
//! default): see docs/performance/jit-design.md.
//!
//! When the VM takes a program, after [`crate::fuse::check`], [`attach`]
//! finds the loops that may have native code. A loop starts at an entry
//! with a native form that a later entry with a native form (or the entry
//! itself) goes back to, and its entries with native forms must reach back
//! to that head. `attach` does not work out the native forms. It only asks
//! of the kind of each entry and of its chain steps whether it has one. It
//! puts [`FastOp::Native`] at each head and keeps the entry it replaced.
//! `run_fused` asks for native code there. A head counts its runs. At the
//! [`HOT_AFTER`]th, the entries of the loop get their native forms and are
//! compiled with `sb_jit` into one function, which the head runs from then
//! on. The function runs entries until it reaches an entry it does not
//! have, a step that cannot do its work, or the end of the budget. It
//! leaves `pc` and the budget as the fused entries would have left them. A
//! step that cannot do its work ends `run_fused` the same as a step of a
//! chain does, and `step` continues from the start of the statement. A head
//! that is not hot yet, or whose loop did not compile, runs the entry it
//! replaced in `run_fused`.
//!
//! This file derives the native form of each entry from the same entries
//! and chain steps that the interpreter runs. The rules of the operators
//! are those of `ops::binary_numbers`: the tests in this file run every
//! operator of the native code on a table of values both ways.
//!
//! Array elements of one or two indexes, in chain steps and in
//! `FastOp::Index1Store`, are read and written by native code through a
//! view of each array, which [`helpers::view`] fills the first time a call
//! uses it. The tests in this file check them against the interpreter's
//! element functions. Pure builtins in chain steps are calls of helpers
//! that run the builtin's own function.
//!
//! PROTOTYPE LIMITS, each needed by the full version:
//! - only loops in which every entry is a chain or a stack-free entry are
//!   compiled: no builtins but the pure ones of chains, no DEF calls,
//!   GOSUBs, host calls or stack entries, so no array elements of three or
//!   four indexes;
//! - a pure builtin is a call of a helper, which builds its arguments as
//!   values;
//! - a view lives for one call of native code, so a loop entered often
//!   for few iterations fills its views each time;
//! - a FOR's NEXT has a native form for integers only;
//! - a loop that keeps failing is left to the interpreter permanently;
//! - a head counts its entries, not the time spent in its loop, so a long
//!   loop entered rarely waits as long as a short one.

mod helpers;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

use sb_jit as j;

use crate::ast::{BinaryOp, UnaryOp};
use crate::bytecode::{Compiled, Literal};
use crate::fuse::{Fast, FastOp, Micro, Var};
use crate::value::Value;
use crate::vars::Vars;

/// The most entries a region takes. The others stay outside it and are
/// reached through the interpreter.
const MOST_ENTRIES: usize = 64;

/// A region that has failed this often, and on at least one run in
/// [`FAILING_SHARE`], is left to the interpreter from then on.
const MOST_FAILURES: u64 = 16;
const FAILING_SHARE: u64 = 8;

/// The number of times a loop's head runs before its loop is compiled.
/// Compiling costs about a millisecond per entry on a handheld
/// (docs/performance/jit-design.md). A loop that runs fewer times than this
/// saves less than that.
const HOT_AFTER: u32 = 200;

/// The caps on what one program can make the JIT spend. Heads beyond
/// [`MOST_HEADS`] stay unchanged, and a loop that would compile past
/// [`MOST_REGIONS`] regions or [`MOST_BYTES`] of code is not compiled.
/// With [`MOST_ENTRIES`] and the fuser's longest chain, they bound the
/// time a program can make the VM compile and the memory it holds.
const MOST_HEADS: usize = 1024;
const MOST_REGIONS: u32 = 256;
const MOST_BYTES: usize = 1 << 20;

/// Whether programs the VM takes from now on, on this thread, get native
/// code. On unless turned off, for measuring and testing the same build
/// both ways.
pub fn set_enabled(on: bool) {
    ENABLED.with(|e| e.set(on));
}

/// Sets the number of times a loop's head runs before its loop is
/// compiled, for programs the VM takes from now on, on this thread: [`HOT_AFTER`] unless
/// set. Tests set 1, so that native code runs from the first iteration;
/// 0 counts as 1.
pub fn set_hot_after(runs: u32) {
    HOT.with(|h| h.set(runs.max(1)));
}

/// The cost of making native code on this thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Loop heads found when programs were taken, and the time it took in
    /// nanoseconds.
    pub candidates: u64,
    pub attach_nanos: u64,
    /// Regions compiled, the entries in them, and the bytes of code.
    pub regions: u64,
    pub entries: u64,
    pub bytes: u64,
    /// Hot loops that did not compile: no region that comes back to its
    /// head, or Cranelift refused it.
    pub refused: u64,
    /// Hot loops not compiled because their program reached a cap.
    pub capped: u64,
    /// Calls of compiled code that ended in a failure, and regions that
    /// failed so often that native code gave them up.
    pub failures: u64,
    pub given_up: u64,
    /// Time to work out hot loops' native forms and compile them, in
    /// nanoseconds, and the longest for one loop.
    pub nanos: u64,
    pub most_nanos: u64,
    /// Time to describe the machine to Cranelift, once per thread, before
    /// the first program: not in `nanos`.
    pub setup_nanos: u64,
}

thread_local! {
    static STATS: Cell<Stats> = Cell::new(Stats::default());
    static ENABLED: Cell<bool> = const { Cell::new(true) };
    static HOT: Cell<u32> = const { Cell::new(HOT_AFTER) };
    #[cfg(test)]
    static LIMITS: Cell<Limits> = const { Cell::new(Limits::MOST) };
}

pub fn stats() -> Stats {
    STATS.with(Cell::get)
}

/// A program's caps, which tests lower.
#[derive(Clone, Copy, Debug)]
struct Limits {
    heads: usize,
    regions: u32,
    bytes: usize,
}

impl Limits {
    const MOST: Limits = Limits {
        heads: MOST_HEADS,
        regions: MOST_REGIONS,
        bytes: MOST_BYTES,
    };

    fn now() -> Limits {
        #[cfg(test)]
        return LIMITS.with(Cell::get);
        #[cfg(not(test))]
        Limits::MOST
    }
}

struct Region {
    code: j::Code,
    runs: Cell<u64>,
    failures: Cell<u64>,
    /// The views of a call, [`j::Code::views`] of them, emptied before
    /// each call.
    views: RefCell<Box<[j::View]>>,
}

/// A loop's head: where [`FastOp::Native`] stands.
struct Head {
    /// The entry it replaced, which runs where native code does not.
    original: Fast,
    /// Its address, and the last entry that goes back to it.
    pc: usize,
    end: usize,
    /// Runs left before the loop is compiled; 0 once it has been, or has
    /// failed to.
    countdown: Cell<u32>,
    code: OnceCell<Region>,
}

struct Table {
    heads: Box<[Head]>,
    limits: Limits,
    /// Regions compiled and their bytes of code.
    regions: Cell<u32>,
    bytes: Cell<usize>,
}

/// A program's native code, kept with it in [`Compiled::native`]. Cloning
/// the program shares the code. Programs compare equal regardless of their
/// native code.
#[derive(Clone, Default)]
pub struct Native {
    table: Option<Rc<Table>>,
}

impl std::fmt::Debug for Native {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Native({} heads, {} regions)",
            self.heads(),
            self.regions()
        )
    }
}

impl PartialEq for Native {
    fn eq(&self, _: &Native) -> bool {
        true
    }
}

/// What a head that cannot find its table runs: nothing, for `step`.
const SLOW: Fast = Fast {
    op: FastOp::Slow,
    len: 1,
    need: 0,
};

/// The result of entering native code.
pub(crate) enum Entered<'a> {
    /// It ran up to `pc`, where the interpreter continues.
    Ran { pc: usize, left: u64 },
    /// A step could not do its work: `step` continues from `pc`.
    Failed { pc: usize, left: u64 },
    /// Not entered: `run_fused` runs this entry, the one the head replaced.
    Interpret(&'a Fast),
}

impl Native {
    fn all_heads(&self) -> &[Head] {
        self.table.as_deref().map_or(&[], |t| &t.heads)
    }

    /// Returns the number of times compiled code has been called, summed
    /// over the regions of the program: once each time a head with code
    /// runs it, whether it then continues, fails or makes no progress. The
    /// runs of a head before its loop is compiled, or after native code
    /// declines it, do not count.
    pub fn runs(&self) -> u64 {
        let regions = self.all_heads().iter().filter_map(|h| h.code.get());
        regions.map(|r| r.runs.get()).sum()
    }

    /// Returns the number of [`Native::runs`] that ended in a step that
    /// could not do its work, which `step` then ran.
    pub fn failures(&self) -> u64 {
        let regions = self.all_heads().iter().filter_map(|h| h.code.get());
        regions.map(|r| r.failures.get()).sum()
    }

    /// Returns the number of regions compiled.
    pub fn regions(&self) -> usize {
        self.table.as_ref().map_or(0, |t| t.regions.get() as usize)
    }

    /// Returns the number of loop heads.
    pub fn heads(&self) -> usize {
        self.all_heads().len()
    }

    /// Runs the loop of head `head`, at `pc`, with `left` of the budget, on
    /// the variables `vars` sees; or compiles it first if it has now run
    /// often enough. Out of line: inlined into `run_fused`, it made the
    /// interpreter's entries 1 to 2% more instructions with native code
    /// off, once it called helpers; a call per entry into a region costs
    /// less.
    #[inline(never)]
    pub(crate) fn enter(
        &self,
        program: &Compiled,
        head: u32,
        vars: &mut Vars,
        pc: usize,
        left: u64,
    ) -> Entered<'_> {
        let Some(table) = self.table.as_deref() else {
            return Entered::Interpret(&SLOW);
        };
        let Some(h) = table.heads.get(head as usize) else {
            return Entered::Interpret(&SLOW);
        };
        // A table that is not this program's (a `Compiled` put together by
        // hand) must not lend it an entry `fuse::check` did not bound here.
        if h.pc != pc {
            return Entered::Interpret(&SLOW);
        }
        let region = match h.code.get() {
            Some(r) => r,
            None => {
                let runs = h.countdown.get();
                if runs > 1 {
                    h.countdown.set(runs - 1);
                    return Entered::Interpret(&h.original);
                }
                if runs == 0 {
                    return Entered::Interpret(&h.original);
                }
                h.countdown.set(0);
                match make(program, table, h) {
                    Some(r) => r,
                    None => return Entered::Interpret(&h.original),
                }
            }
        };
        let (runs, failures) = (region.runs.get(), region.failures.get());
        if failures >= MOST_FAILURES && failures * FAILING_SHARE >= runs {
            return Entered::Interpret(&h.original);
        }
        let [(globals, globals_len), (locals, locals_len)] = vars.native_tables();
        let need = region.code.need();
        if globals_len < need[0] || locals_len < need[1] {
            return Entered::Interpret(&h.original);
        }
        let Some(mut views) = empty_views(region) else {
            return Entered::Interpret(&h.original);
        };
        let mut ctx = j::Ctx {
            tables: [globals.cast(), locals.cast()],
            pc: pc as u64,
            left,
            out: j::Number::default(),
            views: views.as_mut_ptr(),
        };
        // SAFETY: the tables are the ones `vars` holds the only borrows of
        // for the duration of this call, and each has at least the places
        // the code names, checked just above. `Value` is laid out as
        // `layout()` says, which the tests below check. The views are as
        // many as the code uses, empty, and borrowed here alone
        // (`empty_views`). The viewer, `helpers::view`, fills a view from
        // the array's own `Vec`, which nothing can resize or drop during
        // the call: no entry with a native form touches an array but
        // through its elements, and a write over a place that holds one
        // fails. The code touches nothing else (sb_jit) but through the
        // helpers of `helpers`, which `lower_micro` and `shape` call with
        // the arguments each takes, and which catch panics, so nothing
        // unwinds through it.
        let status = unsafe { helpers::run(&region.code, &mut ctx) };
        drop(views);
        region.runs.set(runs + 1);
        let (to, rest) = (ctx.pc as usize, ctx.left);
        match status {
            // Native code that ran nothing would be entered again
            // immediately, without end: the head's own entry runs instead. `run_fused` has
            // checked that it fits the budget, so this is a bug in the
            // code, not something a program can make happen.
            j::EXIT if (to, rest) == (pc, left) => Entered::Interpret(&h.original),
            j::EXIT => Entered::Ran { pc: to, left: rest },
            _ => {
                region.failures.set(failures + 1);
                count_failure(failures + 1, runs + 1);
                Entered::Failed { pc: to, left: rest }
            }
        }
    }
}

/// The views of a call of `region`, each emptied: `None` if they are
/// borrowed already or fewer than its code uses, which leaves the region to
/// the interpreter.
fn empty_views(region: &Region) -> Option<std::cell::RefMut<'_, Box<[j::View]>>> {
    let mut views = region.views.try_borrow_mut().ok()?;
    if views.len() < region.code.views() {
        return None;
    }
    views.fill(j::View::EMPTY);
    Some(views)
}

/// Counts a failure of a region in [`Stats`], and the region as given up
/// if it now has failed often enough: a region given up is not entered
/// again, so this is the only time it crosses the line.
#[cold]
fn count_failure(failures: u64, runs: u64) {
    let mut stats = stats();
    stats.failures += 1;
    if failures >= MOST_FAILURES && failures * FAILING_SHARE >= runs {
        stats.given_up += 1;
    }
    STATS.with(|s| s.set(stats));
}

/// Compiles the loop of head `h`, once: its code, or `None` if it does not
/// compile or its program has reached a cap.
#[cold]
#[inline(never)]
fn make<'a>(program: &Compiled, table: &Table, h: &'a Head) -> Option<&'a Region> {
    let started = Instant::now();
    let mut stats = stats();
    let limits = table.limits;
    let made = 'made: {
        if table.regions.get() >= limits.regions || table.bytes.get() >= limits.bytes {
            stats.capped += 1;
            break 'made None;
        }
        let Some(region) = gather(program, table, h) else {
            stats.refused += 1;
            break 'made None;
        };
        let Ok(code) = j::compile(&region, &layout()) else {
            stats.refused += 1;
            break 'made None;
        };
        let bytes = table.bytes.get().saturating_add(code.size());
        if bytes > limits.bytes {
            stats.capped += 1;
            break 'made None;
        }
        table.bytes.set(bytes);
        table.regions.set(table.regions.get() + 1);
        stats.regions += 1;
        stats.entries += region.entries.len() as u64;
        stats.bytes += code.size() as u64;
        Some(code)
    };
    let nanos = started.elapsed().as_nanos() as u64;
    stats.nanos += nanos;
    stats.most_nanos = stats.most_nanos.max(nanos);
    STATS.with(|s| s.set(stats));
    let code = made?;
    let views = vec![j::View::EMPTY; code.views()].into_boxed_slice();
    let region = Region {
        code,
        runs: Cell::new(0),
        failures: Cell::new(0),
        views: RefCell::new(views),
    };
    // Only this call sets it, after `countdown` went to 0.
    h.code.set(region).ok()?;
    h.code.get()
}

/// Returns the layout of [`Value`] in memory that `#[repr(u8)]` gives: at
/// offset 0 a tag with the number of the variant in declaration order,
/// then the fields of each variant where a `#[repr(C)]` struct would hold
/// them after the tag.
/// The tags of an integer and a real in [`layout`].
const INT_TAG: u8 = 1;
const REAL_TAG: u8 = 2;

fn layout() -> j::Layout {
    #[repr(C)]
    struct IntVariant {
        tag: u8,
        n: i32,
    }
    #[repr(C)]
    struct RealVariant {
        tag: u8,
        x: f64,
    }
    j::Layout {
        size: std::mem::size_of::<Value>() as u32,
        int_tag: INT_TAG,
        real_tag: REAL_TAG,
        first_heap_tag: 3,
        int_offset: std::mem::offset_of!(IntVariant, n) as u32,
        real_offset: std::mem::offset_of!(RealVariant, x) as u32,
    }
}

/// An entry's native form, and the addresses that can follow it.
struct Lowered {
    entry: j::Entry,
    next: Vec<usize>,
}

/// Finds the loops of `program` that may have native code and puts
/// [`FastOp::Native`] at the head of each. Runs after
/// [`crate::fuse::check`], on a program not yet shared. It allocates for
/// the loops it finds, not for each entry.
pub(crate) fn attach(program: &mut Compiled) {
    program.native = Native::default();
    if !ENABLED.with(Cell::get) || cfg!(miri) || !j::SUPPORTED || program.fast.is_empty() {
        return;
    }
    let mut stats = stats();
    if stats.setup_nanos == 0 {
        let at = Instant::now();
        if j::prepare().is_err() {
            return;
        }
        stats.setup_nanos = (at.elapsed().as_nanos() as u64).max(1);
    }
    let started = Instant::now();
    let limits = Limits::now();
    let hot = HOT.with(Cell::get);
    // Each jump back, as (head, from), between entries with native forms.
    let mut back = Vec::new();
    for pc in 0..program.fast.len() {
        goes_to(program, pc, &mut |to| {
            if to <= pc {
                back.push((to, pc));
            }
        });
    }
    back.sort_unstable();
    let mut heads: Vec<Head> = Vec::new();
    for (head, from) in back {
        // Sorted, so the last jump back to a head comes last.
        if let Some(h) = heads.last_mut().filter(|h| h.pc == head) {
            h.end = from;
            continue;
        }
        if !goes_to(program, head, &mut |_| {}) {
            continue;
        }
        heads.push(Head {
            original: program.fast[head],
            pc: head,
            end: from,
            countdown: Cell::new(hot),
            code: OnceCell::new(),
        });
    }
    // A head whose loop cannot come back to it natively would only add a
    // call to each iteration of its loop.
    let (mut tried, mut queue) = (Vec::new(), VecDeque::new());
    heads.retain(|h| closes(program, h, &mut tried, &mut queue));
    heads.truncate(limits.heads);
    for (i, h) in heads.iter().enumerate() {
        // Fewer than `MOST_HEADS`, so the index fits.
        program.fast[h.pc].op = FastOp::Native(i as u32);
    }
    stats.candidates += heads.len() as u64;
    stats.attach_nanos += started.elapsed().as_nanos() as u64;
    STATS.with(|s| s.set(stats));
    if !heads.is_empty() {
        program.native = Native {
            table: Some(Rc::new(Table {
                heads: heads.into(),
                limits,
                regions: Cell::new(0),
                bytes: Cell::new(0),
            })),
        };
    }
}

/// Whether the entry at `pc` has a native form, calling `to` with each
/// address that can follow it if it has. It allocates nothing: what [`lower`]
/// would make of the entry, but for a chain's list of steps.
fn goes_to(program: &Compiled, pc: usize, to: &mut dyn FnMut(usize)) -> bool {
    let p = Places {
        globals: program.globals.len(),
        constants: &program.constants,
    };
    let Some(fast) = program.fast.get(pc) else {
        return false;
    };
    match shape(program, &p, fast.op, pc) {
        None => false,
        Some(Shape::Step(step, next)) => {
            to(next);
            if let Some(j::Step::Jump { target, .. }) = step {
                to(target as usize);
            }
            true
        }
        Some(Shape::For(_, [cont, exit])) => {
            to(cont);
            to(exit);
            true
        }
        Some(Shape::Chain(micro, next)) => {
            if !micro.iter().all(|m| lower_micro(&p, m).is_some()) {
                return false;
            }
            to(next);
            for m in micro {
                if let Some(j::Step::Jump { target, .. }) = lower_micro(&p, m) {
                    to(target as usize);
                }
            }
            true
        }
    }
}

/// Whether the region [`gather`] would make for head `h` comes back to the
/// head, found as `gather` finds its entries, but without lowering them.
/// `tried` and `queue` are its scratch space, kept from head to head.
fn closes(
    program: &Compiled,
    h: &Head,
    tried: &mut Vec<usize>,
    queue: &mut VecDeque<usize>,
) -> bool {
    let (head, end) = (h.pc, h.end);
    tried.clear();
    queue.clear();
    tried.push(head);
    queue.push_back(head);
    let mut entries = 0;
    while let Some(pc) = queue.pop_front() {
        entries += 1;
        let mut back = false;
        goes_to(program, pc, &mut |to| {
            back |= to == head;
            if (head..=end).contains(&to)
                && !tried.contains(&to)
                && entries + queue.len() < MOST_ENTRIES
                && goes_to(program, to, &mut |_| {})
            {
                tried.push(to);
                queue.push_back(to);
            }
        });
        if back {
            return true;
        }
    }
    false
}

/// The region of head `h`'s loop: the entries with native forms it reaches
/// up to the last that goes back to the head, at most [`MOST_ENTRIES`];
/// `None` if none of them goes back to the head, because a region that does
/// not come back saves less than entering native code costs. Only the entries
/// reached get their native forms.
fn gather(program: &Compiled, table: &Table, h: &Head) -> Option<j::Region> {
    let (head, end) = (h.pc, h.end);
    let first = lower(program, table, head)?;
    // Entries looked at, with or without a native form.
    let mut tried = vec![head];
    let mut queue = VecDeque::from([first]);
    let mut entries = Vec::new();
    let mut closes = false;
    while let Some(l) = queue.pop_front() {
        closes |= l.next.contains(&head);
        entries.push(l.entry);
        for &to in &l.next {
            if !(head..=end).contains(&to) || tried.contains(&to) {
                continue;
            }
            if entries.len() + queue.len() >= MOST_ENTRIES {
                break;
            }
            tried.push(to);
            queue.extend(lower(program, table, to));
        }
    }
    let viewer = Some(helpers::view_address());
    closes.then_some(j::Region { entries, viewer })
}

/// The operands and results of one program's entries, as native code names
/// them.
struct Places<'a> {
    globals: usize,
    constants: &'a [Literal],
}

impl Places<'_> {
    /// A place to read: a variable, a chain's hidden place, or the number
    /// a constant's place holds, which is never written.
    fn operand(&self, v: Var) -> Option<j::Operand> {
        self.operand_at(v.table(), v.index())
    }

    /// [`Places::operand`] of the place `index` of `table`.
    fn operand_at(&self, table: usize, index: usize) -> Option<j::Operand> {
        if table == 1 {
            return Some(j::Operand::Place(place(1, index)?));
        }
        let Some(k) = index.checked_sub(self.globals) else {
            return Some(j::Operand::Place(place(0, index)?));
        };
        if k < crate::fuse::TEMPS {
            return Some(j::Operand::Hidden(k as u8));
        }
        match self.constants.get(k)? {
            Literal::Int(n) => Some(j::Operand::Int(*n)),
            Literal::Real(x) => Some(j::Operand::Real(*x)),
            Literal::Str(_) => None,
        }
    }

    fn dest(&self, v: Var) -> Option<j::Dest> {
        match self.operand(v)? {
            j::Operand::Place(p) => Some(j::Dest::Place(p)),
            j::Operand::Hidden(k) => Some(j::Dest::Hidden(k)),
            _ => None,
        }
    }
}

fn place(table: u8, index: usize) -> Option<j::Place> {
    let index = u32::try_from(index).ok()?;
    Some(j::Place { table, index })
}

fn bin_op(op: BinaryOp) -> Option<j::BinOp> {
    use BinaryOp as B;
    use j::BinOp as J;
    Some(match op {
        B::Add => J::Add,
        B::Sub => J::Sub,
        B::Mul => J::Mul,
        B::Div => J::Div,
        B::IntDiv => J::IntDiv,
        B::Mod => J::Mod,
        B::And => J::And,
        B::Or => J::Or,
        B::Xor => J::Xor,
        B::Shl => J::Shl,
        B::Shr => J::Shr,
        B::UShr => J::UShr,
        B::Eq => J::Eq,
        B::NotEq => J::NotEq,
        B::Less => J::Less,
        B::LessEq => J::LessEq,
        B::Greater => J::Greater,
        B::GreaterEq => J::GreaterEq,
        B::RotL | B::RotR | B::LogicalAnd | B::LogicalOr => return None,
    })
}

fn un_op(op: UnaryOp) -> j::UnOp {
    match op {
        UnaryOp::Neg => j::UnOp::Neg,
        UnaryOp::Not => j::UnOp::Not,
        UnaryOp::LogicalNot => j::UnOp::LogicalNot,
    }
}

/// An entry's native form, as far as it can be worked out without
/// allocating.
enum Shape<'a> {
    /// At most one step, then on to the address.
    Step(Option<j::Step>, usize),
    /// A FOR's NEXT, which continues to its loop or its exit.
    For(j::Body, [usize; 2]),
    /// A chain's steps, each to lower, then on to the address.
    Chain(&'a [Micro], usize),
}

/// The shape of entry `op` at `pc`, if it has a native form. An entry
/// that costs nothing has none: a loop of such entries would never use up
/// the budget, and native code would not return.
fn shape<'a>(program: &'a Compiled, p: &Places, op: FastOp, pc: usize) -> Option<Shape<'a>> {
    use FastOp as F;
    let fast = program.fast.get(pc).filter(|f| f.len > 0)?;
    let after = pc + usize::from(fast.len);
    let at = |pc: usize| u32::try_from(pc).ok();
    let binary = |op: BinaryOp, a: Var, b: j::Operand, to: Var| {
        Some(j::Step::Binary {
            op: bin_op(op)?,
            a: p.operand(a)?,
            b,
            to: p.dest(to)?,
        })
    };
    // A jump unless (or when) `a op b`.
    let compare = |op: BinaryOp, a: Var, b: j::Operand, target: u32, when: bool| {
        let op = bin_op(op).filter(|op| op.compares())?;
        Some(j::Step::Jump {
            cond: j::Cond::Compare {
                op,
                a: p.operand(a)?,
                b,
            },
            target,
            when,
        })
    };
    let one = |step: Option<j::Step>| Some(Shape::Step(Some(step?), after));
    let int = j::Operand::Int;
    match op {
        F::Nop => Some(Shape::Step(None, after)),
        F::Jump(to) => Some(Shape::Step(None, to as usize)),
        F::Move { from, to } => one(Some(j::Step::Move {
            from: p.operand(from)?,
            to: p.dest(to)?,
        })),
        F::AddStore(a, b, to) => one(binary(BinaryOp::Add, a, p.operand(b)?, to)),
        F::SubStore(a, b, to) => one(binary(BinaryOp::Sub, a, p.operand(b)?, to)),
        F::MulStore(a, b, to) => one(binary(BinaryOp::Mul, a, p.operand(b)?, to)),
        F::AddStoreInt(a, k, to) => one(binary(BinaryOp::Add, a, int(k), to)),
        F::SubStoreInt(a, k, to) => one(binary(BinaryOp::Sub, a, int(k), to)),
        F::MulStoreInt(a, k, to) => one(binary(BinaryOp::Mul, a, int(k), to)),
        F::AddStoreReal(a, x, to) => {
            let x = j::Operand::Real(crate::fuse::real_of(x));
            one(binary(BinaryOp::Add, a, x, to))
        }
        F::VarsStore { op, a, b, to } => one(binary(op, a, p.operand(b)?, to)),
        F::UnlessEq(a, b, t) => one(compare(BinaryOp::Eq, a, p.operand(b)?, t, false)),
        F::UnlessNotEq(a, b, t) => one(compare(BinaryOp::NotEq, a, p.operand(b)?, t, false)),
        F::UnlessLess(a, b, t) => one(compare(BinaryOp::Less, a, p.operand(b)?, t, false)),
        F::UnlessLessEq(a, b, t) => one(compare(BinaryOp::LessEq, a, p.operand(b)?, t, false)),
        F::UnlessGreater(a, b, t) => one(compare(BinaryOp::Greater, a, p.operand(b)?, t, false)),
        F::UnlessGreaterEq(a, b, t) => {
            one(compare(BinaryOp::GreaterEq, a, p.operand(b)?, t, false))
        }
        F::UnlessEqInt(a, k, t) => one(compare(BinaryOp::Eq, a, int(k), t, false)),
        F::UnlessNotEqInt(a, k, t) => one(compare(BinaryOp::NotEq, a, int(k), t, false)),
        F::UnlessLessInt(a, k, t) => one(compare(BinaryOp::Less, a, int(k), t, false)),
        F::UnlessLessEqInt(a, k, t) => one(compare(BinaryOp::LessEq, a, int(k), t, false)),
        F::UnlessGreaterInt(a, k, t) => one(compare(BinaryOp::Greater, a, int(k), t, false)),
        F::UnlessGreaterEqInt(a, k, t) => one(compare(BinaryOp::GreaterEq, a, int(k), t, false)),
        F::VarsJump { op, a, b, target } => one(compare(op, a, p.operand(b)?, target, false)),
        F::VarsJumpTrue { op, a, b, target } => one(compare(op, a, p.operand(b)?, target, true)),
        F::ForNext {
            var,
            step,
            step_slot,
            to,
            to_slot,
            exit,
            apart: true,
        } => {
            let slot = |v: Var| match p.operand(v)? {
                j::Operand::Place(place) => Some(place),
                _ => None,
            };
            // A real STEP or TO, or a hidden place, leaves it to the
            // interpreter.
            let value = |v: Var| match p.operand(v)? {
                op @ (j::Operand::Place(_) | j::Operand::Int(_)) => Some(op),
                _ => None,
            };
            let body = j::Body::ForNext {
                var: slot(var)?,
                step: value(step)?,
                step_slot: slot(step_slot)?,
                to: value(to)?,
                to_slot: slot(to_slot)?,
                exit,
                cont: at(after)?,
            };
            Some(Shape::For(body, [after, exit as usize]))
        }
        F::Index1Store { base, i, to } => one(index1(p, base, i, to)),
        F::ForCheck {
            var,
            to,
            step,
            exit,
        } => one(Some(j::Step::Jump {
            cond: j::Cond::Within {
                value: p.operand(var)?,
                limit: p.operand(to)?,
                step: p.operand(step)?,
            },
            target: exit,
            when: false,
        })),
        F::Chain { first, count, next } => {
            let first = first as usize;
            let micro = program.micro.get(first..first + usize::from(count))?;
            Some(Shape::Chain(micro, next as usize))
        }
        // PROTOTYPE LIMIT: these use the stack or call out to the
        // interpreter; a FOR's NEXT whose TO or STEP is one of its own
        // slots reads them in an order native code does not keep.
        F::ForNext { apart: false, .. }
        | F::Slow
        | F::Push(_)
        | F::Push2(..)
        | F::Store(_)
        | F::Swap
        | F::Reverse(_)
        | F::JumpIfFalse(_)
        | F::JumpIfTrue(_)
        | F::On { .. }
        | F::Gosub(_)
        | F::Return
        | F::CallDef { .. }
        | F::CallArgs { .. }
        | F::ReturnValue
        | F::Call { .. }
        | F::Host { .. }
        | F::Builtin { .. }
        | F::Unary(_)
        | F::Truthy
        | F::Str(_)
        | F::CallIdx
        | F::CallbackNext(_)
        | F::CallChain { .. }
        | F::Binary(_)
        | F::Swapped(_)
        | F::SwappedStore(..)
        | F::Vars { .. }
        | F::Under { .. }
        | F::UnderStore { .. }
        | F::Index1
        | F::Index2
        | F::Index1Vars { .. }
        | F::Index1Nested { .. }
        | F::StoreIndex1
        | F::StoreIndex2
        | F::StoreIndex1Vars { .. }
        | F::StoreIndex1Nested { .. } => None,
        // A head: [`lower`] looks at the entry it replaced instead.
        F::Native(_) => None,
    }
}

/// The native form of the entry at `pc`, if it has one: for a head, of the
/// entry it replaced.
fn lower(program: &Compiled, table: &Table, pc: usize) -> Option<Lowered> {
    let p = Places {
        globals: program.globals.len(),
        constants: &program.constants,
    };
    let fast = program.fast.get(pc)?;
    let op = match fast.op {
        FastOp::Native(head) => table.heads.get(head as usize)?.original.op,
        op => op,
    };
    let at = |pc: usize| u32::try_from(pc).ok();
    let (steps, next) = match shape(program, &p, op, pc)? {
        Shape::Step(step, next) => (step.into_iter().collect::<Vec<_>>(), next),
        Shape::For(body, next) => {
            let entry = j::Entry {
                pc: at(pc)?,
                len: u32::from(fast.len),
                body,
            };
            return Some(Lowered {
                entry,
                next: next.to_vec(),
            });
        }
        Shape::Chain(micro, next) => {
            let steps = (micro.iter().map(|m| lower_micro(&p, m))).collect::<Option<Vec<_>>>()?;
            (steps, next)
        }
    };
    let mut ahead = vec![next];
    ahead.extend(steps.iter().filter_map(|s| match s {
        j::Step::Jump { target, .. } => Some(*target as usize),
        _ => None,
    }));
    let body = j::Body::Steps {
        steps,
        next: at(next)?,
    };
    let entry = j::Entry {
        pc: at(pc)?,
        len: u32::from(fast.len),
        body,
    };
    Some(Lowered { entry, next: ahead })
}

fn lower_micro(p: &Places, m: &Micro) -> Option<j::Step> {
    use BinaryOp as B;
    use Micro as M;
    let binary = |op: BinaryOp, a: Var, b: j::Operand, to: Var| {
        Some(j::Step::Binary {
            op: bin_op(op)?,
            a: p.operand(a)?,
            b,
            to: p.dest(to)?,
        })
    };
    let vars = |op: BinaryOp, a: Var, b: Var, to: Var| binary(op, a, p.operand(b)?, to);
    let unary = |op: j::UnOp, a: Var, to: Var| {
        Some(j::Step::Unary {
            op,
            a: p.operand(a)?,
            to: p.dest(to)?,
        })
    };
    let jump = |op: BinaryOp, a: Var, b: j::Operand, target: u32, when: bool| {
        let op = bin_op(op)?;
        Some(j::Step::Jump {
            cond: j::Cond::Compare {
                op,
                a: p.operand(a)?,
                b,
            },
            target,
            when,
        })
    };
    let int = j::Operand::Int;
    let real = j::Operand::Real;
    match *m {
        M::Add(a, b, to) => vars(B::Add, a, b, to),
        M::Sub(a, b, to) => vars(B::Sub, a, b, to),
        M::Mul(a, b, to) => vars(B::Mul, a, b, to),
        M::Div(a, b, to) => vars(B::Div, a, b, to),
        M::IntDiv(a, b, to) => vars(B::IntDiv, a, b, to),
        M::Mod(a, b, to) => vars(B::Mod, a, b, to),
        M::And(a, b, to) => vars(B::And, a, b, to),
        M::Or(a, b, to) => vars(B::Or, a, b, to),
        M::Xor(a, b, to) => vars(B::Xor, a, b, to),
        M::Shl(a, b, to) => vars(B::Shl, a, b, to),
        M::Shr(a, b, to) => vars(B::Shr, a, b, to),
        M::Eq(a, b, to) => vars(B::Eq, a, b, to),
        M::NotEq(a, b, to) => vars(B::NotEq, a, b, to),
        M::Less(a, b, to) => vars(B::Less, a, b, to),
        M::LessEq(a, b, to) => vars(B::LessEq, a, b, to),
        M::Greater(a, b, to) => vars(B::Greater, a, b, to),
        M::GreaterEq(a, b, to) => vars(B::GreaterEq, a, b, to),
        M::Binary(op, a, b, to) => vars(op, a, b, to),
        M::AddInt(a, k, to) => binary(B::Add, a, int(k), to),
        M::SubInt(a, k, to) => binary(B::Sub, a, int(k), to),
        M::MulInt(a, k, to) => binary(B::Mul, a, int(k), to),
        M::AndInt(a, k, to) => binary(B::And, a, int(k), to),
        M::BinaryInt(op, a, k, to) => binary(op, a, int(k), to),
        M::AddReal(a, x, to) => binary(B::Add, a, real(x), to),
        M::SubReal(a, x, to) => binary(B::Sub, a, real(x), to),
        M::MulReal(a, x, to) => binary(B::Mul, a, real(x), to),
        M::BinaryReal(op, a, x, to) => binary(op, a, real(x), to),
        M::Neg(a, to) => unary(j::UnOp::Neg, a, to),
        M::Unary(op, a, to) => unary(un_op(op), a, to),
        M::Truthy(a, to) => unary(j::UnOp::Truthy, a, to),
        M::Move { from, to } => Some(j::Step::Move {
            from: p.operand(from)?,
            to: p.dest(to)?,
        }),
        M::JumpIfFalse { cond, target } => Some(j::Step::Jump {
            cond: j::Cond::Truth(p.operand(cond)?),
            target,
            when: false,
        }),
        M::JumpIfTrue { cond, target } => Some(j::Step::Jump {
            cond: j::Cond::Truth(p.operand(cond)?),
            target,
            when: true,
        }),
        M::JumpEq(j) => jump(B::Eq, j.a, p.operand(j.b)?, j.target, j.when),
        M::JumpNotEq(j) => jump(B::NotEq, j.a, p.operand(j.b)?, j.target, j.when),
        M::JumpLess(j) => jump(B::Less, j.a, p.operand(j.b)?, j.target, j.when),
        M::JumpLessEq(j) => jump(B::LessEq, j.a, p.operand(j.b)?, j.target, j.when),
        M::JumpGreater(j) => jump(B::Greater, j.a, p.operand(j.b)?, j.target, j.when),
        M::JumpGreaterEq(j) => jump(B::GreaterEq, j.a, p.operand(j.b)?, j.target, j.when),
        M::JumpEqInt(j) => jump(B::Eq, j.a, int(j.k), j.target, j.when),
        M::JumpNotEqInt(j) => jump(B::NotEq, j.a, int(j.k), j.target, j.when),
        M::JumpLessInt(j) => jump(B::Less, j.a, int(j.k), j.target, j.when),
        M::JumpLessEqInt(j) => jump(B::LessEq, j.a, int(j.k), j.target, j.when),
        M::JumpGreaterInt(j) => jump(B::Greater, j.a, int(j.k), j.target, j.when),
        M::JumpGreaterEqInt(j) => jump(B::GreaterEq, j.a, int(j.k), j.target, j.when),
        M::Commit { to, charged } => Some(j::Step::Commit {
            to,
            charged: u32::from(charged),
        }),
        M::Index1 { base, i, to } => index1(p, base, i, to),
        M::Index2 { base, i, j, to } => Some(j::Step::Load {
            array: array(p, base)?,
            index: j::Index::Two(p.operand(i)?, p.operand(j)?),
            to: p.dest(to)?,
        }),
        M::StoreIndex1 { value, base, i } => Some(j::Step::Store {
            array: array(p, base)?,
            index: j::Index::One(p.operand(i)?),
            value: p.operand(value)?,
        }),
        M::StoreIndex2 { value, base, i, j } => Some(j::Step::Store {
            array: array(p, base)?,
            index: j::Index::Two(p.operand(i)?, p.operand(j)?),
            value: p.operand(value)?,
        }),
        M::Builtin { id, argc, args, to } => {
            let argc = usize::from(argc);
            if !crate::builtins::is_pure_call(id, argc) {
                return None;
            }
            let mut operands = [j::Operand::Int(0); 3];
            for (k, operand) in operands.iter_mut().enumerate().take(argc) {
                // More than one argument sits in places in a row.
                *operand = p.operand_at(args.table(), args.index().checked_add(k)?)?;
            }
            pure_call(id, operands.get(..argc)?, p.dest(to)?)
        }
        // PROTOTYPE LIMIT: a pushed value needs the stack.
        M::Push(_) => None,
    }
}

/// The place of an array, which the viewer reads where it is: a variable,
/// never a hidden place or a constant, which hold no arrays.
fn array(p: &Places, v: Var) -> Option<j::Place> {
    match p.operand(v)? {
        j::Operand::Place(place) => Some(place),
        _ => None,
    }
}

/// The call of `helper` with `args`, which must be what it takes.
fn helper_call(helper: usize, args: &[j::Arg], to: Option<j::Dest>) -> Option<j::Step> {
    let mut all = [None; j::MOST_ARGS];
    if args.len() > all.len() {
        return None;
    }
    for (slot, arg) in all.iter_mut().zip(args) {
        *slot = Some(*arg);
    }
    Some(j::Step::Call {
        helper,
        args: all,
        to,
    })
}

/// The call of pure builtin `id` on `args`, to `to`: one argument in a
/// variable is passed where it is, so that `LEN` can take an array or a
/// string; any other argument as a number, which native code checks
/// before the call.
fn pure_call(id: u16, args: &[j::Operand], to: j::Dest) -> Option<j::Step> {
    let id = j::Arg::Number(j::Operand::Int(i32::from(id)));
    let in_place = matches!(args, [j::Operand::Place(_)]);
    let helper = helpers::pure_address(args.len(), in_place)?;
    let mut all = vec![id];
    all.extend(args.iter().map(|&a| match a {
        j::Operand::Place(p) if in_place => j::Arg::Address(p),
        a => j::Arg::Number(a),
    }));
    helper_call(helper, &all, Some(to))
}

/// `base[i]` to `to`, for `Micro::Index1` and `FastOp::Index1Store`.
fn index1(p: &Places, base: Var, i: Var, to: Var) -> Option<j::Step> {
    Some(j::Step::Load {
        array: array(p, base)?,
        index: j::Index::One(p.operand(i)?),
        to: p.dest(to)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops;
    use crate::value::{ArrayData, Num};

    /// Checks what `layout()` says about `Value` against the values themselves.
    #[test]
    fn values_are_laid_out_as_native_code_reads_them() {
        let l = layout();
        let tag = |v: &Value| {
            // SAFETY: test only. A `#[repr(u8)]` enum's first byte is its
            // tag, which is always initialized.
            unsafe { *(v as *const Value).cast::<u8>() }
        };
        assert_eq!(tag(&Value::Default), 0);
        assert_eq!(tag(&Value::Int(-7)), l.int_tag);
        assert_eq!(tag(&Value::Real(0.5)), l.real_tag);
        assert_eq!(tag(&Value::str("A")), 3);
        assert!(l.first_heap_tag <= 3);
        let int = Value::Int(-123_456_789);
        let real = Value::Real(-1.25e300);
        // SAFETY: test only: the payloads where the layout says they are,
        // initialized in the variants they belong to.
        let (n, x) = unsafe {
            let n = *(&int as *const Value)
                .cast::<u8>()
                .add(l.int_offset as usize)
                .cast::<i32>();
            let x = *(&real as *const Value)
                .cast::<u8>()
                .add(l.real_offset as usize)
                .cast::<f64>();
            (n, x)
        };
        assert_eq!((n, x), (-123_456_789, -1.25e300));
        assert_eq!(l.size as usize, std::mem::size_of::<Value>());
    }

    const OPS: [BinaryOp; 18] = [
        BinaryOp::Add,
        BinaryOp::Sub,
        BinaryOp::Mul,
        BinaryOp::Div,
        BinaryOp::IntDiv,
        BinaryOp::Mod,
        BinaryOp::And,
        BinaryOp::Or,
        BinaryOp::Xor,
        BinaryOp::Shl,
        BinaryOp::Shr,
        BinaryOp::UShr,
        BinaryOp::Eq,
        BinaryOp::NotEq,
        BinaryOp::Less,
        BinaryOp::LessEq,
        BinaryOp::Greater,
        BinaryOp::GreaterEq,
    ];

    fn values() -> Vec<Value> {
        let mut v: Vec<Value> = [
            i32::MIN,
            i32::MIN + 1,
            -65536,
            -2,
            -1,
            0,
            1,
            2,
            3,
            31,
            32,
            46341,
            65536,
            i32::MAX - 1,
            i32::MAX,
        ]
        .into_iter()
        .map(Value::Int)
        .collect();
        v.extend(
            [
                0.0,
                -0.0,
                0.5,
                -1.5,
                3.0,
                1e300,
                -1e300,
                2147483648.0,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NAN,
                -f64::NAN,
            ]
            .map(Value::Real),
        );
        v.push(Value::Default);
        v.push(Value::str("S"));
        v
    }

    /// Returns the kind and bits of a number, `None` for any other value.
    fn kind_and_bits(v: &Value) -> Option<(u8, u64)> {
        match *v {
            Value::Int(n) => Some((1, n as u32 as u64)),
            Value::Real(x) => Some((2, x.to_bits())),
            _ => None,
        }
    }

    /// Runs one entry on `table`: `Ok` with the address the interpreter
    /// continues at, `Err` with where it failed.
    fn run_entry(steps: Vec<j::Step>, table: &mut [Value]) -> Result<u32, (u64, u64)> {
        let code = one_entry(steps);
        assert!(code.need()[0] <= table.len());
        let mut empty: [Value; 0] = [];
        let mut views = vec![j::View::EMPTY; code.views()];
        let mut ctx = j::Ctx {
            tables: [table.as_mut_ptr().cast(), empty.as_mut_ptr().cast()],
            pc: 0,
            left: 10,
            out: j::Number::default(),
            views: views.as_mut_ptr(),
        };
        // SAFETY: test only: the table holds every place the steps name,
        // and the views are as many as the code uses, empty.
        let status = unsafe { code.run(&mut ctx) };
        match status {
            j::EXIT => {
                assert_eq!((ctx.pc, ctx.left), (100, 6));
                Ok(ctx.pc as u32)
            }
            _ => Err((ctx.pc, ctx.left)),
        }
    }

    fn at(index: u32) -> j::Place {
        j::Place { table: 0, index }
    }

    /// Every operator of the native code, on every pair of values, both from
    /// places and with the right side carried in the step: the result is the
    /// same as that of `ops::binary_numbers`, to the bit, or the statement is
    /// left to the interpreter where `binary_numbers` leaves it.
    #[test]
    fn native_operators_agree_with_the_interpreter() {
        if !j::SUPPORTED {
            return;
        }
        let values = values();
        for op in OPS {
            let jop = bin_op(op).expect("supported");
            for a in &values {
                for b in &values {
                    let want = ops::binary_numbers(op, a, b).map(Value::from);
                    let forms = [
                        j::Operand::Place(at(1)),
                        match *b {
                            Value::Int(n) => j::Operand::Int(n),
                            Value::Real(x) => j::Operand::Real(x),
                            _ => j::Operand::Place(at(1)),
                        },
                    ];
                    for b_form in forms {
                        let mut table = [a.clone(), b.clone(), Value::Int(0)];
                        let steps = vec![j::Step::Binary {
                            op: jop,
                            a: j::Operand::Place(at(0)),
                            b: b_form,
                            to: j::Dest::Place(at(2)),
                        }];
                        let got = run_entry(steps, &mut table).ok().map(|_| table[2].clone());
                        let what = format!("{op:?} {a:?} {b:?} as {b_form:?}");
                        match (&want, &got) {
                            (Some(w), Some(g)) => {
                                assert_eq!(kind_and_bits(w), kind_and_bits(g), "{what}")
                            }
                            (None, None) => {}
                            // Native code may leave more to the
                            // interpreter, never less.
                            (Some(_), None) => {}
                            (None, Some(g)) => panic!("{what}: native {g:?}, interpreter fails"),
                        }
                        // A comparison's jump goes where its value says.
                        if jop.compares() {
                            let mut table = [a.clone(), b.clone(), Value::Int(0)];
                            let steps = vec![j::Step::Jump {
                                cond: j::Cond::Compare {
                                    op: jop,
                                    a: j::Operand::Place(at(0)),
                                    b: b_form,
                                },
                                target: 50,
                                when: true,
                            }];
                            let code = one_entry(steps);
                            let jumped = match run_on(&code, &mut table) {
                                (j::EXIT, pc, _) => Some(pc == 50),
                                _ => None,
                            };
                            let truth = want.as_ref().map(|w| matches!(w, Value::Int(1)));
                            match (truth, jumped) {
                                (Some(t), Some(j)) => assert_eq!(t, j, "{what} jump"),
                                (None, Some(_)) => panic!("{what}: native jumps"),
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn native_unary_operators_agree_with_the_interpreter() {
        if !j::SUPPORTED {
            return;
        }
        for op in [UnaryOp::Neg, UnaryOp::Not, UnaryOp::LogicalNot] {
            for a in values() {
                let want = ops::unary_number(op, &a).map(Value::from);
                let mut table = [a.clone(), Value::Int(0)];
                let steps = vec![j::Step::Unary {
                    op: un_op(op),
                    a: j::Operand::Place(at(0)),
                    to: j::Dest::Place(at(1)),
                }];
                let got = run_entry(steps, &mut table).ok().map(|_| table[1].clone());
                match (&want, &got) {
                    (Some(w), Some(g)) => {
                        assert_eq!(kind_and_bits(w), kind_and_bits(g), "{op:?} {a:?}")
                    }
                    (None, Some(g)) => panic!("{op:?} {a:?}: native {g:?}"),
                    _ => {}
                }
            }
        }
    }

    /// Compiles one entry of `steps` at address 0, costing 4, then on to
    /// 100, with the viewer of `helpers`.
    fn one_entry(steps: Vec<j::Step>) -> j::Code {
        let region = j::Region {
            entries: vec![j::Entry {
                pc: 0,
                len: 4,
                body: j::Body::Steps { steps, next: 100 },
            }],
            viewer: Some(helpers::view_address()),
        };
        j::compile(&region, &layout()).expect("compiles")
    }

    /// Runs `code` on `table` with a budget of 10: the status, `pc` and the
    /// budget left.
    fn run_on(code: &j::Code, table: &mut [Value]) -> (u32, u64, u64) {
        assert!(code.need()[0] <= table.len() && code.need()[1] == 0);
        let mut views = vec![j::View::EMPTY; code.views()];
        let mut ctx = j::Ctx {
            tables: [table.as_mut_ptr().cast(), std::ptr::null_mut()],
            pc: 0,
            left: 10,
            out: j::Number::default(),
            views: views.as_mut_ptr(),
        };
        // SAFETY: test only: the table holds every place the code names,
        // checked above, and it names none of the other table. The views
        // are as many as the code uses, empty, and the viewer is the one
        // of `helpers`.
        let status = unsafe { code.run(&mut ctx) };
        (status, ctx.pc, ctx.left)
    }

    /// A FOR's test, `ForCheck`, on every triple of values as counter, TO
    /// and STEP, with STEP from a place and carried as a constant: it
    /// continues where `for_continues` says so, goes to the exit where it
    /// says not, and fails exactly where it fails.
    #[test]
    fn native_for_checks_agree_with_the_interpreter() {
        if !j::SUPPORTED {
            return;
        }
        let values = values();
        let check = |step: j::Operand| j::Step::Jump {
            cond: j::Cond::Within {
                value: j::Operand::Place(at(0)),
                limit: j::Operand::Place(at(1)),
                step,
            },
            target: 50,
            when: false,
        };
        let from_place = one_entry(vec![check(j::Operand::Place(at(2)))]);
        for s in &values {
            let carried = match *s {
                Value::Int(n) => Some(one_entry(vec![check(j::Operand::Int(n))])),
                Value::Real(x) => Some(one_entry(vec![check(j::Operand::Real(x))])),
                _ => None,
            };
            for v in &values {
                for t in &values {
                    let want = crate::vm::for_continues(v, t, s);
                    for code in std::iter::once(&from_place).chain(&carried) {
                        let mut table = [v.clone(), t.clone(), s.clone()];
                        let got = match run_on(code, &mut table) {
                            (j::EXIT, 100, 6) => Some(true),
                            (j::EXIT, 50, 6) => Some(false),
                            (j::FAIL, 0, 10) => None,
                            other => panic!("{v:?} {t:?} {s:?}: {other:?}"),
                        };
                        assert_eq!(got, want, "FOR {v:?} TO {t:?} STEP {s:?}");
                    }
                }
            }
        }
    }

    /// The bases the element tests read and write: arrays of each kind, of
    /// one, two and three dimensions, and values that are not arrays.
    fn bases() -> Vec<Value> {
        use crate::value::{Array, ElemType};
        let array = |elem: ElemType, dims: Vec<usize>| {
            let mut a = Array::new(elem, dims);
            match &mut a.data {
                ArrayData::Int(v) => {
                    (v.iter_mut().enumerate()).for_each(|(k, e)| *e = k as i32 - 2)
                }
                ArrayData::Real(v) => {
                    (v.iter_mut().enumerate()).for_each(|(k, e)| *e = k as f64 * 0.5)
                }
                ArrayData::Str(_) => {}
            }
            Value::Array(Rc::new(a.into()))
        };
        vec![
            array(ElemType::Int, vec![4]),
            array(ElemType::Real, vec![4]),
            // One element: an access of the wrong width would read past it.
            array(ElemType::Int, vec![1]),
            array(ElemType::Real, vec![1]),
            array(ElemType::Str, vec![2]),
            array(ElemType::Int, vec![3, 4]),
            array(ElemType::Real, vec![2, 3]),
            array(ElemType::Int, vec![2, 2, 2]),
            Value::Array(Rc::new(Array::new(ElemType::Int, vec![0]).into())),
            Value::str("AB"),
            Value::Int(3),
            Value::Real(1.5),
            Value::Default,
        ]
    }

    /// A deep copy, so that a store into one array leaves the other alone.
    fn deep(v: &Value) -> Value {
        match v {
            Value::Array(a) => Value::Array(Rc::new(a.borrow().clone().into())),
            v => v.clone(),
        }
    }

    /// An array's shape and elements, reals by their bits, for comparing.
    fn contents(v: &Value) -> Option<(Vec<usize>, Vec<u64>)> {
        let Value::Array(a) = v else {
            return None;
        };
        let a = a.borrow();
        let data = match &a.data {
            ArrayData::Int(v) => v.iter().map(|n| *n as u32 as u64).collect(),
            ArrayData::Real(v) => v.iter().map(|x| x.to_bits()).collect(),
            ArrayData::Str(v) => v.iter().map(|s| s.borrow().len() as u64).collect(),
        };
        Some((a.dims.clone(), data))
    }

    /// A number as an operand a step carries, `None` for other values.
    fn carried(v: &Value) -> Option<j::Operand> {
        match *v {
            Value::Int(n) => Some(j::Operand::Int(n)),
            Value::Real(x) => Some(j::Operand::Real(x)),
            _ => None,
        }
    }

    fn load(index: j::Index, to: j::Dest) -> j::Step {
        j::Step::Load {
            array: at(0),
            index,
            to,
        }
    }

    fn store(index: j::Index, value: j::Operand) -> j::Step {
        j::Step::Store {
            array: at(0),
            index,
            value,
        }
    }

    /// Native reads of `base[i]` and `base[i,j]` on every base and every
    /// pair of the 29 values as indexes, from places and carried as
    /// constants: the same number to the bit as `element1` and `element2`
    /// give, or a failure where they fail, before anything is written.
    #[test]
    fn native_element_reads_agree_with_the_interpreter() {
        if !j::SUPPORTED {
            return;
        }
        use j::{Dest, Index, Operand};
        let values = values();
        let from = |k: u32| Operand::Place(at(k));
        let read1 = |i: Operand| {
            one_entry(vec![
                load(Index::One(i), Dest::Hidden(0)),
                j::Step::Move {
                    from: Operand::Hidden(0),
                    to: Dest::Place(at(3)),
                },
            ])
        };
        let read2 =
            |i: Operand, jx: Operand| one_entry(vec![load(Index::Two(i, jx), Dest::Place(at(3)))]);
        let placed = [read1(from(1)), read2(from(1), from(2))];
        for b in &bases() {
            for i in &values {
                for jx in &values {
                    let mut forms: Vec<(&j::Code, Option<Num>)> = vec![
                        (&placed[0], crate::vm::element1(b, i)),
                        (&placed[1], crate::vm::element2(b, i, jx)),
                    ];
                    let carried_code = carried(i).map(|ci| {
                        let cj = carried(jx).map(|cj| read2(ci, cj));
                        (read1(ci), cj)
                    });
                    if let Some((r1, r2)) = &carried_code {
                        forms.push((r1, crate::vm::element1(b, i)));
                        if let Some(r2) = r2 {
                            forms.push((r2, crate::vm::element2(b, i, jx)));
                        }
                    }
                    for (code, want) in forms {
                        let mut table = [b.clone(), i.clone(), jx.clone(), Value::Int(77)];
                        let what = format!("{b:?} [{i:?}, {jx:?}]");
                        match (run_on(code, &mut table), want) {
                            ((j::EXIT, 100, 6), Some(n)) => {
                                let want = kind_and_bits(&Value::from(n));
                                assert_eq!(kind_and_bits(&table[3]), want, "{what}");
                            }
                            ((j::FAIL, 0, 10), None) => {
                                assert!(matches!(table[3], Value::Int(77)), "{what}");
                            }
                            (got, want) => panic!("{what}: native {got:?}, interpreter {want:?}"),
                        }
                    }
                }
            }
        }
    }

    /// Native writes of `base[i]=v` and `base[i,j]=v` on every base, every
    /// index and every stored value of the 29, the value from a place and,
    /// for one index, carried as a constant: the array afterwards is the
    /// same to the bit as after `set_element1` and `set_element2`, and
    /// native code fails exactly where those decline, with the array
    /// unchanged.
    #[test]
    fn native_element_writes_agree_with_the_interpreter() {
        if !j::SUPPORTED {
            return;
        }
        use j::{Index, Operand};
        let values = values();
        let from = |k: u32| Operand::Place(at(k));
        let store1 = one_entry(vec![store(Index::One(from(1)), from(2))]);
        let carried1: Vec<Option<j::Code>> = (values.iter())
            .map(|v| carried(v).map(|c| one_entry(vec![store(Index::One(from(1)), c)])))
            .collect();
        let store2 = one_entry(vec![store(Index::Two(from(1), from(2)), from(3))]);
        // Two indexes over fewer values, so that the run stays short; the
        // reals among them truncate in and out of range.
        let few: Vec<Value> = [0, 1, 3, 4, 5, 15, 16, 17, 22, 24, 25, 27, 28]
            .iter()
            .map(|&k| values[k].clone())
            .collect();
        for b in &bases() {
            let before = contents(b);
            for i in &values {
                for (v, carried) in values.iter().zip(&carried1) {
                    for code in std::iter::once(&store1).chain(carried) {
                        let (mine, theirs) = (deep(b), deep(b));
                        let mut table = [mine.clone(), i.clone(), v.clone()];
                        let done = crate::vm::set_element1(&theirs, i, v);
                        let what = format!("{b:?} [{i:?}] = {v:?}");
                        match run_on(code, &mut table) {
                            (j::EXIT, 100, 6) => assert!(done, "{what}"),
                            (j::FAIL, 0, 10) => {
                                assert!(!done, "{what}");
                                assert_eq!(contents(&mine), before, "{what}");
                            }
                            other => panic!("{what}: {other:?}"),
                        }
                        assert_eq!(contents(&mine), contents(&theirs), "{what}");
                    }
                }
                for jx in &few {
                    for v in &values {
                        let (mine, theirs) = (deep(b), deep(b));
                        let mut table = [mine.clone(), i.clone(), jx.clone(), v.clone()];
                        let done = crate::vm::set_element2(&theirs, i, jx, v);
                        let what = format!("{b:?} [{i:?}, {jx:?}] = {v:?}");
                        match run_on(&store2, &mut table) {
                            (j::EXIT, 100, 6) => assert!(done, "{what}"),
                            (j::FAIL, 0, 10) => assert!(!done, "{what}"),
                            other => panic!("{what}: {other:?}"),
                        }
                        assert_eq!(contents(&mine), contents(&theirs), "{what}");
                    }
                }
            }
        }
    }

    /// Two places that name one array share its data: a store through one
    /// between two reads through the other shows in the second read, and
    /// not in the first.
    #[test]
    fn a_store_through_one_name_shows_through_the_other() {
        if !j::SUPPORTED {
            return;
        }
        use j::{Dest, Index, Operand};
        let read = |to: Dest| j::Step::Load {
            array: at(1),
            index: Index::One(Operand::Int(1)),
            to,
        };
        let code = one_entry(vec![
            read(Dest::Hidden(0)),
            store(Index::One(Operand::Int(1)), Operand::Int(9)),
            read(Dest::Place(at(2))),
            j::Step::Move {
                from: Operand::Hidden(0),
                to: Dest::Place(at(3)),
            },
        ]);
        let a = bases().swap_remove(0);
        let mut table = [a.clone(), a.clone(), Value::Int(0), Value::Int(0)];
        assert_eq!(run_on(&code, &mut table), (j::EXIT, 100, 6));
        assert!(matches!(table[2], Value::Int(9)), "{:?}", table[2]);
        assert!(matches!(table[3], Value::Int(-1)), "{:?}", table[3]);
        assert!(matches!(
            crate::vm::element1(&a, &Value::Int(1)),
            Some(Num::Int(9))
        ));
    }

    /// An array borrowed elsewhere gets a view every access misses: native
    /// code fails with nothing written, and the interpreter then meets the
    /// borrow itself.
    #[test]
    fn an_element_of_a_borrowed_array_is_left_to_the_interpreter() {
        if !j::SUPPORTED {
            return;
        }
        let code = one_entry(vec![load(
            j::Index::One(j::Operand::Int(1)),
            j::Dest::Place(at(1)),
        )]);
        let array = bases().swap_remove(0);
        let Value::Array(a) = &array else {
            unreachable!("the first base is an array");
        };
        let held = a.borrow_mut();
        let mut table = [array.clone(), Value::Int(0)];
        assert_eq!(run_on(&code, &mut table), (j::FAIL, 0, 10));
        drop(held);
        assert!(matches!(table[1], Value::Int(0)));
        assert_eq!(run_on(&code, &mut table), (j::EXIT, 100, 6));
        assert!(matches!(table[1], Value::Int(-1)));
    }

    /// A region's views are refused when they are fewer than its code
    /// uses or borrowed already, and emptied before each call otherwise.
    #[test]
    fn views_are_checked_and_emptied_before_each_call() {
        if !j::SUPPORTED {
            return;
        }
        let code = one_entry(vec![load(
            j::Index::One(j::Operand::Int(0)),
            j::Dest::Hidden(0),
        )]);
        assert_eq!(code.views(), 1);
        let dirty = j::View {
            ints: 1 << 40,
            filled: 1,
            ..j::View::EMPTY
        };
        let region = |views: Vec<j::View>| Region {
            code: one_entry(vec![load(
                j::Index::One(j::Operand::Int(0)),
                j::Dest::Hidden(0),
            )]),
            runs: Cell::new(0),
            failures: Cell::new(0),
            views: RefCell::new(views.into_boxed_slice()),
        };
        assert!(empty_views(&region(Vec::new())).is_none());
        let r = region(vec![dirty; 2]);
        let views = empty_views(&r).expect("enough views");
        assert!(views.iter().all(|v| *v == j::View::EMPTY));
        assert!(empty_views(&r).is_none(), "borrowed");
        drop(views);
        assert!(empty_views(&r).is_some());
    }

    /// Every pure builtin, through native code, on every value of the 29
    /// for one argument (from a place, which also takes strings and
    /// arrays, and carried as a constant) and on pairs and triples of fewer
    /// for more: the same number to the bit as the builtin's own function
    /// gives, or a failure where it fails or gives no number, with nothing
    /// written.
    #[test]
    fn native_pure_builtins_agree_with_the_interpreter() {
        if !j::SUPPORTED {
            return;
        }
        use crate::builtins;
        let values = values();
        let mut ones = values.clone();
        ones.extend(bases());
        ones.push(Value::str(""));
        let few: Vec<Value> = [0, 4, 5, 6, 8, 14, 15, 16, 17, 19, 22, 25, 26, 27]
            .iter()
            .map(|&k| values[k].clone())
            .collect();
        let fewer: Vec<Value> = [0, 5, 6, 15, 17, 22, 25]
            .iter()
            .map(|&k| values[k].clone())
            .collect();
        let mut tried = 0;
        let names = [
            "LEN", "ASC", "INT", "FLOAT", "FLOOR", "ROUND", "CEIL", "ABS", "SGN", "SQR", "POW",
            "EXP", "LOG", "SIN", "COS", "TAN", "ASIN", "ACOS", "ATAN", "SINH", "COSH", "TANH",
            "DEG", "RAD", "MIN", "MAX",
        ];
        for name in names {
            let id = builtins::lookup(name, builtins::Form::Function).expect("a builtin");
            assert!((1..=3).any(|n| builtins::is_pure_call(id, n)), "{name}");
            let builtins::Kind::Function(f) = builtins::get(id).kind else {
                unreachable!("pure builtins are functions");
            };
            for argc in (1..=3).filter(|&n| builtins::is_pure_call(id, n)) {
                let mut sets: Vec<Vec<Value>> = Vec::new();
                match argc {
                    1 => sets.extend(ones.iter().map(|v| vec![v.clone()])),
                    2 => {
                        for a in &few {
                            sets.extend(few.iter().map(|b| vec![a.clone(), b.clone()]));
                        }
                    }
                    _ => {
                        for a in &fewer {
                            for b in &fewer {
                                sets.extend(
                                    fewer.iter().map(|c| vec![a.clone(), b.clone(), c.clone()]),
                                );
                            }
                        }
                    }
                }
                let placed: Vec<j::Operand> = (1..=argc as u32)
                    .map(|k| j::Operand::Place(at(k)))
                    .collect();
                let from_places = one_entry(vec![
                    pure_call(id, &placed, j::Dest::Place(at(0))).expect("lowers"),
                ]);
                for args in sets {
                    let want = match f(&args) {
                        Ok(Value::Int(n)) => Some((1, n as u32 as u64)),
                        Ok(Value::Real(x)) => Some((2, x.to_bits())),
                        _ => None,
                    };
                    let constants: Option<Vec<j::Operand>> = args.iter().map(carried).collect();
                    let numbers = constants.is_some();
                    let constants = constants.map(|c| {
                        one_entry(vec![
                            pure_call(id, &c, j::Dest::Place(at(0))).expect("lowers"),
                        ])
                    });
                    for code in std::iter::once(&from_places).chain(&constants) {
                        let mut table = vec![Value::Int(77)];
                        table.extend(args.iter().cloned());
                        let what = format!("{name}{args:?}");
                        match (run_on(code, &mut table), want) {
                            ((j::EXIT, 100, 6), Some(w)) => {
                                assert_eq!(kind_and_bits(&table[0]), Some(w), "{what}")
                            }
                            ((j::FAIL, 0, 10), want) => {
                                assert!(matches!(table[0], Value::Int(77)), "{what}");
                                // Native code leaves more to the
                                // interpreter only where it takes no
                                // value but a number.
                                assert!(want.is_none() || (argc > 1 && !numbers), "{what}");
                            }
                            (got, want) => panic!("{what}: native {got:?}, interpreter {want:?}"),
                        }
                        tried += 1;
                    }
                }
            }
        }
        assert!(tried > 4000, "{tried}");
    }

    /// A helper's panic comes out of `helpers::run` once native code has
    /// returned, as a panic of the caller's, which the runtime reports as
    /// `Internal Error`; the process does not abort.
    #[test]
    fn a_panic_in_a_helper_is_raised_after_native_code() {
        if !j::SUPPORTED {
            return;
        }
        let code = one_entry(vec![j::Step::Call {
            helper: helpers::panics as extern "C" fn(*mut j::Ctx) -> u32 as usize,
            args: [None; j::MOST_ARGS],
            to: None,
        }]);
        let mut ctx = j::Ctx {
            tables: [std::ptr::null_mut(); 2],
            pc: 0,
            left: 10,
            out: j::Number::default(),
            views: std::ptr::null_mut(),
        };
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: test only: the code names no place and calls only
            // the test helper, which takes nothing but the `Ctx`.
            unsafe { helpers::run(&code, &mut ctx) }
        }));
        let message = caught.expect_err("the panic comes out");
        assert_eq!(message.downcast_ref::<&str>(), Some(&"a helper's panic"));
        // Native code failed back to the start of the entry before it
        // returned.
        assert_eq!((ctx.pc, ctx.left), (0, 10));
    }

    /// A write over a string or an array is left to the interpreter, which
    /// drops it; nothing is written.
    #[test]
    fn native_code_does_not_write_over_strings() {
        if !j::SUPPORTED {
            return;
        }
        let mut table = [Value::Int(1), Value::str("KEEP")];
        let steps = vec![j::Step::Move {
            from: j::Operand::Place(at(0)),
            to: j::Dest::Place(at(1)),
        }];
        assert_eq!(run_entry(steps, &mut table), Err((0, 10)));
        assert!(matches!(&table[1], Value::Str(s) if s.borrow().len() == 4));
    }

    /// Loops of the kinds native code takes, and one whose head fails in
    /// every iteration (`B` holds a string), which native code then declines.
    const LOOPS: &[&str] = &[
        "VAR A%,B%\nFOR I=1 TO 300\nA%=(A%+I*3) AND 1023\nB%=B% XOR (A%<<1)\nNEXT\n?A%,B%",
        "FOR J=1 TO 5\nFOR I=1 TO 50\nA=A+I*J\nNEXT\nNEXT\n?A",
        "WHILE A<1000\nA=A+3\nWEND\n?A",
        "VAR C,T\nFOR I=1 TO 200\nC=C+1:IF C>=60 THEN C=0:T=T+1\nNEXT\n?C,T",
        "FOR I=1 TO 100\nK=I MOD 5\nIF K==0 THEN R=R+1 ELSE R=R-3\nNEXT\n?R",
        "B=\"AB\"\nFOR I=1 TO 300\nC=B*2\nD=D+I\nNEXT\n?C,D",
    ];

    /// What a run of `source` in slices of `budget` shows, and how many
    /// heads and regions its program has at the end, with `limits` and
    /// loops compiled after `hot` runs, or with no native code for `None`.
    fn run_program(
        source: &str,
        budget: u32,
        how: Option<(Limits, u32)>,
    ) -> (Vec<String>, [usize; 2]) {
        let mut host = crate::host::TextHost::default();
        let program = crate::compile(source, &host).expect("compiles");
        set_enabled(how.is_some());
        let (limits, hot) = how.unwrap_or((Limits::MOST, HOT_AFTER));
        LIMITS.with(|l| l.set(limits));
        set_hot_after(hot);
        let mut vm = crate::vm::Vm::new(program);
        set_enabled(true);
        LIMITS.with(|l| l.set(Limits::MOST));
        set_hot_after(HOT_AFTER);
        let mut seen = Vec::new();
        for _ in 0..1_000_000 {
            let result = vm.run(&mut host, budget);
            let shown = match &result {
                Ok(status) => format!("{status:?}"),
                Err(e) => format!("{e} {:?} {} {}", e.kind, e.line, e.col),
            };
            seen.push(format!(
                "{shown} {} {} {}",
                vm.executed(),
                vm.line(),
                vm.col()
            ));
            if !matches!(result, Ok(crate::vm::Status::Running)) {
                break;
            }
        }
        seen.push(host.output.clone());
        let native = &vm.program().native;
        (seen, [native.heads(), native.regions()])
    }

    /// Heads whose loops are not compiled, because of a cap or a head that
    /// keeps failing, run the entries they replaced, the same as without
    /// native code; the caps hold.
    #[test]
    fn caps_and_dead_heads_change_nothing_seen() {
        if !j::SUPPORTED {
            return;
        }
        let most = Limits::MOST;
        // The caps, and the most regions each allows.
        let caps = [
            (most, usize::MAX),
            (Limits { regions: 0, ..most }, 0),
            (Limits { bytes: 1, ..most }, 0),
            (Limits { regions: 1, ..most }, 1),
            (Limits { heads: 1, ..most }, 1),
        ];
        for source in LOOPS {
            for budget in [1, 3, 7, 100, 1_000_000] {
                let (plain, _) = run_program(source, budget, None);
                for (limits, most_regions) in caps {
                    for hot in [1, 5] {
                        let how = Some((limits, hot));
                        let (seen, [heads, made]) = run_program(source, budget, how);
                        let what = format!("{source} {limits:?} after {hot} in {budget}");
                        assert_eq!(seen, plain, "{what}");
                        assert!(heads > 0 && heads <= limits.heads, "{what}: {heads}");
                        assert!(made <= most_regions.min(heads), "{what}: {made}");
                        // Uncapped, every loop here compiles, in slices
                        // long enough for its entries.
                        let capped = most_regions < usize::MAX || budget < 100;
                        assert!(capped || made > 0, "{what}");
                    }
                }
            }
        }
    }

    /// Native code that stops where it started, as it does with less of the
    /// budget than its head costs (which `run_fused` never gives it), hands
    /// back the head's own entry rather than being entered again without end.
    #[test]
    fn native_code_that_runs_nothing_is_not_entered_again() {
        if !j::SUPPORTED {
            return;
        }
        let host = crate::host::TextHost::default();
        let source = "VAR A%\nFOR I=1 TO 300\nA%=A%+I\nNEXT";
        let program = crate::compile(source, &host).expect("compiles");
        set_hot_after(1);
        let vm = crate::vm::Vm::new(program);
        set_hot_after(HOT_AFTER);
        let program = vm.program();
        let at = (program.fast.iter())
            .position(|f| matches!(f.op, FastOp::Native(_)))
            .expect("a head");
        let FastOp::Native(head) = program.fast[at].op else {
            unreachable!("found above");
        };
        let len = u64::from(program.fast[at].len);
        let places = crate::fuse::global_places(&program);
        let mut globals = vec![Value::Int(0); places];
        let mut locals = Vec::new();
        let mut vars = Vars::new(&mut globals, &mut locals, places);
        let got = program.native.enter(&program, head, &mut vars, at, len - 1);
        assert!(matches!(
            got,
            Entered::Interpret(f) if f.len == program.fast[at].len
                && !matches!(f.op, FastOp::Native(_))
        ));
        assert_eq!((program.native.regions(), program.native.runs()), (1, 1));
        assert_eq!(program.native.failures(), 0);
    }

    /// A loop that runs to its end natively is entered once and never
    /// fails. One whose head fails in every iteration fails until native
    /// code declines it.
    #[test]
    fn runs_and_failures_count_calls_of_compiled_code() {
        if !j::SUPPORTED {
            return;
        }
        let counts = |source: &str| {
            let mut host = crate::host::TextHost::default();
            let program = crate::compile(source, &host).expect("compiles");
            set_hot_after(1);
            let mut vm = crate::vm::Vm::new(program);
            set_hot_after(HOT_AFTER);
            while let Ok(crate::vm::Status::Running) = vm.run(&mut host, 1_000_000) {}
            let native = &vm.program().native;
            (native.runs(), native.failures())
        };
        let before = stats();
        assert_eq!(counts(LOOPS[0]), (1, 0));
        assert_eq!(
            (stats().failures, stats().given_up),
            (before.failures, before.given_up)
        );
        let (runs, failures) = counts(LOOPS[5]);
        assert_eq!((runs, failures), (MOST_FAILURES, MOST_FAILURES));
        let after = stats();
        assert_eq!(after.failures - before.failures, MOST_FAILURES);
        assert_eq!(after.given_up - before.given_up, 1);
    }

    /// An entry that costs nothing has no native form.
    #[test]
    fn entries_that_cost_nothing_are_not_lowered() {
        let table = Table {
            heads: Box::new([]),
            limits: Limits::MOST,
            regions: Cell::new(0),
            bytes: Cell::new(0),
        };
        let host = crate::host::TextHost::default();
        let mut program = crate::compile(LOOPS[0], &host).expect("compiles");
        let pcs: Vec<usize> = (0..program.fast.len())
            .filter(|&pc| lower(&program, &table, pc).is_some())
            .collect();
        assert!(!pcs.is_empty());
        for &pc in &pcs {
            program.fast[pc].len = 0;
            assert!(lower(&program, &table, pc).is_none(), "{pc}");
            assert!(!goes_to(&program, pc, &mut |_| {}), "{pc}");
        }
    }

    /// What [`attach`] asks of an entry without lowering it is at least as
    /// much as [`lower`] gives, with the same addresses to continue to.
    #[test]
    fn heads_are_found_for_every_entry_that_lowers() {
        let table = Table {
            heads: Box::new([]),
            limits: Limits::MOST,
            regions: Cell::new(0),
            bytes: Cell::new(0),
        };
        let mut lowered = 0;
        for source in LOOPS {
            let host = crate::host::TextHost::default();
            let program = crate::compile(source, &host).expect("compiles");
            for pc in 0..program.fast.len() {
                let mut next = Vec::new();
                let may = goes_to(&program, pc, &mut |to| next.push(to));
                if let Some(l) = lower(&program, &table, pc) {
                    lowered += 1;
                    assert!(may, "{source} {pc}");
                    assert_eq!(next, l.next, "{source} {pc}");
                }
            }
        }
        assert!(lowered > 10, "{lowered}");
    }
}
