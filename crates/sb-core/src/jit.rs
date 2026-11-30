//! Native code for the fused entries, with the `jit` feature (off by
//! default): see docs/performance/jit-design.md.
//!
//! When the VM takes a program, after [`crate::fuse::check`], [`attach`]
//! finds the loops that may have native code. A loop starts at an entry
//! with a native form that a later entry with a native form (or the entry
//! itself) goes back to, and its entries with native forms must reach back
//! to that head. `attach` does not work out the native forms. It only asks
//! of the kind of each entry and of its chain steps whether it has one. It
//! copies the program's entries for `run_fused` to run
//! ([`Native::entries`]) and puts [`FastOp::Native`] at each head in the
//! copy. `run_fused` stops there, and the VM asks for native code
//! ([`Native::enter`]). A head counts its runs
//! ([`Native::set_aside`]). When there are enough, the entries of the loop
//! get their native forms and are compiled with `sb_jit` into one
//! function, which the head runs from then on. The function runs entries until it reaches an entry it does not
//! have, a step that cannot do its work, or the end of the budget. It
//! leaves `pc` and the budget as the fused entries would have left them. A
//! step that cannot do its work ends `run_fused` the same as a step of a
//! chain does, and `step` continues from the start of the statement. Where
//! a loop did not compile or was given up, the entry the head replaced
//! stands in the copy again.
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
//! The entries that work on numbers on the stack (`Push`, `Binary`,
//! `Truthy`, `JumpIfFalse`, `Index1Vars` and the others [`stack_form`]
//! names) have native forms on stack values: the number at each depth of
//! the stack, counted from the loop's head, is kept in a register, and
//! [`Native::enter`] pushes the ones native code hands back when it
//! returns. A push of anything but a number leaves native code before
//! that entry.
//!
//! PROTOTYPE LIMITS, each needed by the full version:
//! - no DEF calls, GOSUBs, host calls or builtins but the pure ones: a
//!   loop with one of them has no region;
//! - an array or a string on the stack (`INC M%[J]`, a string argument)
//!   has no native form, so no array elements of three or four indexes;
//! - a region whose calls cost more than they save is given up, by
//!   estimates over all its calls ([`ENTER_COST`] and what follows it);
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

/// A region must earn its calls: save more instructions of the machine
/// than calling it costs. Both sides are estimates from counts on x86-64
/// (docs/performance/jit-design.md, "Regions that continue after
/// calls"), in instructions:
///
/// - a call costs [`ENTER_COST`], a view that native code fills through
///   the viewer [`FILL_COST`], and one [`Native::enter`] fills before the
///   call [`PREFILL_COST`];
/// - the interpreter spends about [`ENTRY_SAVES`] more than native code
///   on each entry and [`UNIT_SAVES`] more on each instruction of the
///   program an entry stands for. A region's entries give its saving per
///   instruction of the program, which a call multiplies by what it ran.
///
/// A region whose calls have cost more than they saved, looked at every
/// [`EARN_AFTER`] calls, is left to the interpreter from then on: one
/// that leaves each time round before an entry that declines, or runs
/// little between two calls, or fills many views for it.
const EARN_AFTER: u64 = 64;
const ENTER_COST: i64 = 350;
const FILL_COST: i64 = 175;
const PREFILL_COST: i64 = 80;
const ENTRY_SAVES: u64 = 30;
const UNIT_SAVES: u64 = 8;

/// What the interpreter would spend more than native code on entries
/// that cost `units` of the budget together.
fn saves(entries: u64, units: u64) -> u64 {
    entries * ENTRY_SAVES + units * UNIT_SAVES
}

/// What compiling one entry costs, in instructions of the machine (an
/// estimate from x86-64: 33 ms for 109 entries). A loop is compiled when
/// its head has run often enough for the interpreter to have spent about
/// that much more on it than native code would have ([`saves`]): from
/// then on native code can at worst double what the loop has cost. A
/// long loop that is entered a few times a frame waits for thousands of
/// runs; a short one that runs thousands of times a frame is compiled
/// in its first frame.
const COMPILE_COST: u64 = 1_000_000;

/// The number of times the head of a loop of `entries` entries, which
/// save `most` together when each runs once, runs before the loop is
/// compiled: at least [`HOT_AFTER`].
fn hot_after(entries: u64, most: u64) -> u32 {
    let runs = entries.saturating_mul(COMPILE_COST) / most.max(1);
    u32::try_from(runs).unwrap_or(u32::MAX).max(HOT_AFTER)
}

/// The least number of times a loop's head runs before its loop is compiled.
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
/// compiled, for programs the VM takes from now on, on this thread: worked
/// out for each loop ([`hot_after`]) unless set. Tests set 1, so that native code runs from the first iteration;
/// 0 counts as 1.
pub fn set_hot_after(runs: u32) {
    HOT.with(|h| h.set(Some(runs.max(1))));
}

/// Sets whether a region must earn its calls, for programs the VM takes
/// from now on, on this thread: it must, unless set. Tests turn the rule
/// off, so that every loop that can have a region has one and keeps it,
/// however little it saves.
pub fn set_earning(on: bool) {
    EARN.with(|e| e.set(on));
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
    static HOT: Cell<Option<u32>> = const { Cell::new(None) };
    static EARN: Cell<bool> = const { Cell::new(true) };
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
    /// The budget its calls have used: the instructions of the program
    /// that native code ran.
    units: Cell<u64>,
    /// What an instruction of the program run natively saves, in 16ths
    /// of an instruction of the machine ([`saves`], over its entries).
    saves: u64,
    /// What its calls have saved less what they cost, in instructions of
    /// the machine.
    gain: Cell<i64>,
    /// Whether it failed too often or earned too little, and is left to
    /// the interpreter.
    given_up: Cell<bool>,
    scratch: RefCell<Scratch>,
}

/// What a region's calls of native code work in, kept from call to call
/// so that a call sets up only what changes.
struct Scratch {
    ctx: j::Ctx,
    /// The views of a call, [`j::Code::views`] of them, empty when a
    /// call starts.
    views: Box<[j::View]>,
    /// Whether a view may hold something: the last call filled one, or
    /// they have not been emptied yet.
    used: bool,
}

impl Scratch {
    fn new(views: Box<[j::View]>) -> Scratch {
        Scratch {
            ctx: j::Ctx::new([std::ptr::null_mut(); 2], 0, 0, std::ptr::null_mut()),
            views,
            used: true,
        }
    }
}

/// Where [`FastOp::Native`] stands: a loop's head, or a resume point, an
/// entry of a loop that follows a call the interpreter makes, where the
/// loop's code is entered again.
struct Head {
    /// The entry it replaced, which runs where native code does not.
    original: Fast,
    /// Its address, and the last entry that goes back to it.
    pc: usize,
    end: usize,
    /// The head of the loop whose code runs from here: a head's own
    /// number, or the number of a resume point's loop.
    of: u32,
    /// Whether the loop comes back to its head through entries with
    /// native forms alone. Such a loop resumes after calls only; another
    /// also at statements behind entries the interpreter keeps.
    natively: bool,
    /// Whether [`FastOp::Native`] stands at `pc` in [`Native::entries`],
    /// in place of `original`: a head until its loop fails to compile or
    /// is given up, a resume point while its loop has code that is not
    /// given up.
    live: Cell<bool>,
    /// A live resume point's entry point in its loop's code, and the depth
    /// of the stack there ([`j::Code::point`]).
    point: Cell<(u32, u8)>,
    /// The views that calls from here have filled, by their numbers:
    /// [`Native::enter`] fills them before the next call from here.
    prefill: Cell<u64>,
    /// Runs left before the loop is compiled; 0 once it has been, or has
    /// failed to.
    countdown: Cell<u32>,
    /// The times native code was not entered here for what the stack or
    /// the tables held ([`MOST_DECLINES`]).
    declines: Cell<u8>,
    /// What [`Native::set_aside`] has measured of the loop while it is not
    /// compiled.
    pace: Cell<Pace>,
    code: OnceCell<Region>,
}

impl Head {
    /// Sets whether the record, of number `number`, is live: whether
    /// [`FastOp::Native`] stands in `entries` for the entry it replaced.
    fn stand(&self, entries: &RefCell<Vec<Fast>>, number: u32, live: bool) {
        self.live.set(live);
        // A VM running the entries (of a program that shares this one's
        // native code, in a call from native code: there is none today)
        // keeps them as they are. A head left standing while not live
        // declines; one left out is not entered.
        let Ok(mut entries) = entries.try_borrow_mut() else {
            return;
        };
        if let Some(entry) = entries.get_mut(self.pc) {
            *entry = match live {
                true => Fast {
                    op: FastOp::Native(number),
                    ..self.original
                },
                false => self.original,
            };
        }
    }
}

/// How often a loop that is not compiled yet reaches its head.
#[derive(Clone, Copy, Default)]
struct Pace {
    /// The fewest instructions the VM ran from one run of the head to the
    /// next, of `samples` measured; 0 before the first.
    period: u32,
    samples: u8,
    /// The VM's count of instructions at the run of the head from which
    /// the next is being measured.
    since: Option<u64>,
}

/// The times the instructions between two runs of a head are measured.
const PACE_SAMPLES: u8 = 4;

struct Table {
    heads: Box<[Head]>,
    limits: Limits,
    /// Whether a region must earn its calls ([`set_earning`]).
    earn: bool,
    /// Regions compiled and their bytes of code.
    regions: Cell<u32>,
    bytes: Cell<usize>,
    /// The head set aside ([`Native::set_aside`]), with the VM's count of
    /// instructions when it was, and whether for one entry only.
    aside: Cell<Option<(u32, u64, bool)>>,
}

/// A program's native code, kept with it in [`Compiled::native`]. Cloning
/// the program shares the code. Programs compare equal regardless of their
/// native code.
#[derive(Clone, Default)]
pub struct Native {
    table: Option<Rc<Table>>,
    /// The program's [`Compiled::fast`] as `run_fused` runs it, with
    /// [`FastOp::Native`] in place of the entry at each live record.
    /// The VM borrows them while it runs them; a record changes them
    /// where it enters native code, with no run going on. [`attach`]
    /// copies them from the entries [`crate::fuse::check`] bounded, and
    /// [`Head::stand`] changes the kind of an entry only, so each names
    /// the places `check` allowed (which `unchecked-vars` relies on).
    entries: Rc<RefCell<Vec<Fast>>>,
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

/// The times a record may decline before it stands down
/// ([`Native::decline`]).
const MOST_DECLINES: u8 = 16;

/// The VM's stack, for [`Native::enter`]: its values, and how many of them
/// are those of the running DEF or program, above where its call or the
/// EXEC that started it left the stack.
pub(crate) struct Stack<'a, F: FnOnce(&[Value]) -> usize> {
    pub values: &'a mut Vec<Value>,
    /// Counts them, when a resume point asks.
    pub above: F,
}

/// The result of entering native code.
pub(crate) enum Entered {
    /// It ran up to `pc`, where the interpreter continues.
    Ran { pc: usize, left: u64 },
    /// A step could not do its work: `step` continues from `pc`.
    Failed { pc: usize, left: u64 },
    /// Not entered, and nothing changed: `step` runs on from the entry the
    /// head replaced.
    Declined,
    /// Not entered: the loop is not compiled yet, and its head counts its
    /// runs ([`Native::set_aside`]).
    Counting,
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
        let heads = self.all_heads().iter().enumerate();
        heads.filter(|(i, h)| h.of as usize == *i).count()
    }

    /// Returns the number of resume points: the entries after calls where
    /// a loop's code can be entered again.
    pub fn resumes(&self) -> usize {
        self.all_heads().len() - self.heads()
    }

    /// The entries `run_fused` runs.
    #[inline(always)]
    pub(crate) fn entries(&self) -> std::cell::Ref<'_, Vec<Fast>> {
        self.entries.borrow()
    }

    /// Sets head `head` aside after [`Entered::Counting`], at the VM's
    /// count of instructions `now`: the entry it replaced stands in the
    /// entries until [`Native::put_back`], so the loop runs without
    /// stopping at its head, and its runs are counted by the
    /// instructions run until then. What one run takes is measured
    /// first, a few times: the head is set aside for its own entry
    /// only, and its next run shows how many instructions lie between
    /// the two. One head is aside at a time: the one before it stands
    /// again, so a loop in the loop counts its own runs, and stops this
    /// count when it starts. Returns the count of instructions at which
    /// the VM puts the head back, `stop` at most: where the loop has run
    /// often enough to be compiled. `None` if the head could not be set
    /// aside, and `step` must run its entry.
    pub(crate) fn set_aside(&self, head: u32, now: u64, stop: u64) -> Option<u64> {
        let table = self.table.as_deref()?;
        let h = table.heads.get(head as usize)?;
        self.put_back(now);
        let mut pace = h.pace.get();
        let measured = pace.since.take().map(|since| now.saturating_sub(since));
        if let Some(ran) = measured {
            let ran = u32::try_from(ran).unwrap_or(u32::MAX).max(1);
            pace.period = if pace.samples == 0 {
                ran
            } else {
                pace.period.min(ran)
            };
            pace.samples += 1;
        }
        // The head's own entry alone, to measure from; or as many runs as
        // are left to count.
        let alone = measured.is_none() && pace.samples < PACE_SAMPLES;
        if alone {
            pace.since = Some(now);
        }
        let runs = if alone {
            0
        } else {
            u64::from(h.countdown.get())
        };
        let most = runs.saturating_mul(u64::from(pace.period));
        *self.entries.try_borrow_mut().ok()?.get_mut(h.pc)? = h.original;
        h.pace.set(pace);
        table.aside.set(Some((head, now, alone)));
        // At least the head's own entry, so that the loop runs on.
        let most = most.max(u64::from(h.original.len));
        Some(now.saturating_add(most).min(stop))
    }

    /// Ends [`Native::set_aside`] at the VM's count of instructions `now`:
    /// the head set aside has run once, and once more for each time the
    /// instructions between two of its runs were run since, and stands at
    /// its place again. An estimate: some of the instructions may have
    /// run outside the loop, and the runs of a loop differ.
    #[inline(always)]
    pub(crate) fn put_back(&self, now: u64) {
        if let Some(table) = self.table.as_deref()
            && let Some((head, since, alone)) = table.aside.take()
        {
            self.count(table, head, now.saturating_sub(since), alone);
        }
    }

    #[cold]
    #[inline(never)]
    fn count(&self, table: &Table, head: u32, ran: u64, alone: bool) {
        let Some(h) = table.heads.get(head as usize) else {
            return;
        };
        let period = u64::from(h.pace.get().period);
        let runs = match alone || period == 0 {
            true => 1,
            false => (ran / period).max(1),
        };
        let left = u64::from(h.countdown.get()).saturating_sub(runs).max(1);
        h.countdown.set(left as u32);
        h.stand(&self.entries, head, h.live.get());
    }

    /// Counts a time record `head` was not entered for what the stack or
    /// the tables held. `step` runs the entry it replaced, which costs
    /// more than the entry did: a record that keeps declining stands down.
    #[cold]
    fn decline(&self, h: &Head, head: u32) -> Entered {
        let declines = h.declines.get().saturating_add(1);
        h.declines.set(declines);
        if declines >= MOST_DECLINES {
            h.stand(&self.entries, head, false);
        }
        Entered::Declined
    }

    /// Runs the loop of head `head`, at `pc`, with `left` of the budget, on
    /// the variables `vars` sees; or compiles it first if it has now run
    /// often enough. A resume point runs its loop's code from its own
    /// entry, if the loop has code, taking the numbers the code expects
    /// off `stack`, of which `above` are those of the running DEF or
    /// program. What native code leaves on the stack is pushed back when
    /// it returns. Called between two runs of `run_fused`, never in it:
    /// the call in an arm of its match cost every other entry up to a
    /// seventh more instructions (docs/performance/jit-design.md,
    /// "Entering native code outside the dispatch loop").
    #[inline(never)]
    pub(crate) fn enter<F: FnOnce(&[Value]) -> usize>(
        &self,
        program: &Compiled,
        head: u32,
        vars: &mut Vars,
        stack: Stack<F>,
        pc: usize,
        left: u64,
    ) -> Entered {
        let Stack {
            values: stack,
            above,
        } = stack;
        // Nothing for a head that cannot find its record: `step` runs on.
        let slow = Entered::Failed { pc, left };
        let Some(table) = self.table.as_deref() else {
            return slow;
        };
        let Some(h) = table.heads.get(head as usize) else {
            return slow;
        };
        if h.pc != pc {
            return slow;
        }
        if !h.live.get() {
            return Entered::Declined;
        }
        let resumes = h.of != head;
        let region = match (resumes, h.code.get()) {
            (false, Some(r)) => r,
            (false, None) => {
                let runs = h.countdown.get();
                if runs > 1 {
                    return Entered::Counting;
                }
                if runs == 0 {
                    return Entered::Declined;
                }
                h.countdown.set(0);
                match make(program, table, head, h) {
                    Some(r) => {
                        wake(table, &self.entries, head, true);
                        r
                    }
                    None => {
                        wake(table, &self.entries, head, false);
                        return Entered::Declined;
                    }
                }
            }
            // A resume point waits for its loop's head to compile the loop.
            (true, _) => match table.heads.get(h.of as usize).and_then(|l| l.code.get()) {
                Some(r) => r,
                None => return Entered::Declined,
            },
        };
        if region.given_up.get() {
            return Entered::Declined;
        }
        // Where the code starts, and how many stack values it takes there.
        // A resume point's are on the VM's stack: the numbers its loop left
        // there before the call and the call's results. Anything else
        // there (a string a function gave, a stack of another depth than
        // the lowering worked out) leaves the entry to the interpreter.
        let (start, depth) = match resumes {
            false => (0, 0),
            true => {
                let (start, depth) = h.point.get();
                let depth = usize::from(depth);
                let mut numbers = depth <= j::MOST_STACK && depth <= stack.len();
                if depth > 0 && numbers {
                    numbers = above(stack) == depth;
                    for v in stack.iter().rev().take(depth) {
                        numbers &= matches!(v, Value::Int(_) | Value::Real(_));
                    }
                }
                if !numbers {
                    return self.decline(h, head);
                }
                (start, depth)
            }
        };
        let Some(mut scratch) = empty_views(region) else {
            return self.decline(h, head);
        };
        let Scratch { ctx, views, used } = &mut *scratch;
        // The views that calls from here used before are filled now, as
        // the viewer would fill them at their first use, without its
        // call from native code. Before the tables' pointers are taken:
        // this reads the tables through `vars`.
        let prefill = h.prefill.get();
        let mut rest = prefill;
        while rest != 0 {
            let k = rest.trailing_zeros() as usize;
            rest &= rest - 1;
            let place = region.code.view_places().get(k);
            let value = place.and_then(|p| vars.place(usize::from(p.table), p.index as usize));
            if let (Some(view), Some(value)) = (views.get_mut(k), value) {
                *view = j::View {
                    filled: 1,
                    ..helpers::describe(value)
                };
                *used = true;
            }
        }
        let [(globals, globals_len), (locals, locals_len)] = vars.native_tables();
        let need = region.code.need();
        if globals_len < need[0] || locals_len < need[1] {
            return self.decline(h, head);
        }
        ctx.tables = [globals.cast(), locals.cast()];
        (ctx.pc, ctx.left) = (pc as u64, left);
        ctx.views = views.as_mut_ptr();
        (ctx.entry, ctx.depth, ctx.fills) = (start, depth as u32, 0);
        // From the top down: the values are numbers, checked above, which
        // need no dropping.
        for to in ctx.stack.iter_mut().take(depth).rev() {
            *to = match stack.pop() {
                Some(Value::Int(n)) => j::Number {
                    tag: u32::from(INT_TAG),
                    bits: n as i64 as u64,
                },
                Some(Value::Real(x)) => j::Number {
                    tag: u32::from(REAL_TAG),
                    bits: x.to_bits(),
                },
                _ => unreachable!("checked above to be numbers"),
            };
        }
        // SAFETY: the tables are the ones `vars` holds the only borrows of
        // for the duration of this call, and each has at least the places
        // the code names, checked just above. `Value` is laid out as
        // `layout()` says, which the tests below check. The entry point is
        // one `Code::point` gave for this code, and the first `depth`
        // stack values are numbers, made just above. The views are as
        // many as the code uses, each empty or filled just above by
        // `helpers::describe` from the place it stands for, and borrowed
        // here alone with the `Ctx` (`empty_views`). The viewer, `helpers::view`, fills a view from
        // the array's own `Vec`, which nothing can resize or drop during
        // the call: no entry with a native form touches an array but
        // through its elements, and a write over a place that holds one
        // fails. The code touches nothing else (sb_jit) but through the
        // helpers of `helpers`, which `lower_micro` and `shape` call with
        // the arguments each takes, and which catch panics, so nothing
        // unwinds through it.
        let status = unsafe { helpers::run(&region.code, ctx) };
        // Native code counts a fill before it touches a view, so a call
        // that counted none and did not fail has left them all empty.
        *used |= ctx.fills > 0 || status != j::EXIT;
        if ctx.fills > 0 {
            let filled = views.iter().take(64).enumerate();
            let filled = filled.filter(|(_, v)| v.filled != 0);
            h.prefill
                .set(filled.fold(prefill, |mask, (k, _)| mask | 1 << k));
        }
        if ctx.depth > 0 {
            hand_over(ctx, stack);
        }
        let (to, rest, fills) = (ctx.pc as usize, ctx.left, u64::from(ctx.fills));
        drop(scratch);
        let runs = region.runs.get() + 1;
        let ran = left.saturating_sub(rest);
        // Most calls fill no view: no count of bits for them.
        let views_cost = match (fills, prefill) {
            (0, 0) => 0,
            _ => fills as i64 * FILL_COST + i64::from(prefill.count_ones()) * PREFILL_COST,
        };
        let saved = (ran.saturating_mul(region.saves) >> 4) as i64;
        let gain = region.gain.get() + saved - ENTER_COST - views_cost;
        region.gain.set(gain);
        region.units.set(region.units.get() + ran);
        region.runs.set(runs);
        // The rules that give a region up are looked at when a call fails
        // and every [`EARN_AFTER`] calls, not on each.
        if status != j::EXIT || runs.is_multiple_of(EARN_AFTER) {
            settle_up(table, &self.entries, h.of, region, status != j::EXIT);
        }
        match status {
            // Native code that ran nothing would be entered again
            // immediately, without end: `step` runs the head's own entry
            // instead. `run_fused` has checked that the head fits the
            // budget, so this is a bug in the code, not something a
            // program can make happen.
            j::EXIT if (to, rest) == (pc, left) => self.decline(h, head),
            j::EXIT => Entered::Ran { pc: to, left: rest },
            _ => Entered::Failed { pc: to, left: rest },
        }
    }
}

/// Pushes the stack values native code left in `ctx`, bottom first: the
/// numbers the interpreter's entries would have left on the stack up to
/// the point where native code stopped.
#[inline(always)]
fn hand_over(ctx: &j::Ctx, stack: &mut Vec<Value>) {
    stack.reserve(ctx.depth as usize);
    for n in ctx.stack.iter().take(ctx.depth as usize) {
        // Native code writes stack values with one of the two tags only
        // (sb_jit's `write_stack`); no program can make it write another.
        assert!(n.tag == u32::from(INT_TAG) || n.tag == u32::from(REAL_TAG));
        stack.push(match n.tag == u32::from(INT_TAG) {
            true => Value::Int(n.bits as i32),
            false => Value::Real(f64::from_bits(n.bits)),
        });
    }
}

/// What a call of `region` works in, with every view empty: `None` if it
/// is borrowed already or holds fewer views than the code uses, which
/// leaves the region to the interpreter. The views are written again only
/// if one may have been filled since they were last emptied.
fn empty_views(region: &Region) -> Option<std::cell::RefMut<'_, Scratch>> {
    let mut scratch = region.scratch.try_borrow_mut().ok()?;
    if scratch.views.len() < region.code.views() {
        return None;
    }
    if scratch.used {
        scratch.views.fill(j::View::EMPTY);
        scratch.used = false;
    }
    Some(scratch)
}

/// Sets whether the records of loop `number` are live: its head's and its
/// resume points', each with its entry point in the loop's code. Once per
/// change of a loop's state, over all records.
#[cold]
fn wake(table: &Table, entries: &RefCell<Vec<Fast>>, number: u32, live: bool) {
    let code = (table.heads.get(number as usize)).and_then(|h| h.code.get());
    for (i, h) in table.heads.iter().enumerate() {
        if h.of != number {
            continue;
        }
        // A resume point is live only with its entry point in the code.
        let point = match (live, i == number as usize, code) {
            (false, _, _) => None,
            (true, true, _) => Some((0, 0)),
            (true, false, Some(r)) => u32::try_from(h.pc).ok().and_then(|pc| r.code.point(pc)),
            (true, false, None) => None,
        };
        h.point.set(point.unwrap_or((0, 0)));
        h.stand(entries, i as u32, point.is_some());
    }
}

/// Counts a call of loop `number`'s `region` that failed, if it did, and
/// gives the region up if it now fails too often or has earned too
/// little.
#[cold]
#[inline(never)]
fn settle_up(
    table: &Table,
    entries: &RefCell<Vec<Fast>>,
    number: u32,
    region: &Region,
    failed: bool,
) {
    let (runs, gain) = (region.runs.get(), region.gain.get());
    let failures = region.failures.get() + u64::from(failed);
    region.failures.set(failures);
    if failed {
        let mut stats = stats();
        stats.failures += 1;
        STATS.with(|s| s.set(stats));
    }
    let failing = failures >= MOST_FAILURES && failures * FAILING_SHARE >= runs;
    let idle = table.earn && runs.is_multiple_of(EARN_AFTER) && gain < 0;
    if failing || idle {
        give_up(region);
        wake(table, entries, number, false);
    }
}

/// Leaves `region` to the interpreter from now on, and counts it in
/// [`Stats`]: a region given up is not called again, so this runs once.
#[cold]
fn give_up(region: &Region) {
    region.given_up.set(true);
    let mut stats = stats();
    stats.given_up += 1;
    STATS.with(|s| s.set(stats));
}

/// Compiles the loop of head `h`, once: its code, or `None` if it does not
/// compile or its program has reached a cap.
#[cold]
#[inline(never)]
fn make<'a>(program: &Compiled, table: &Table, head: u32, h: &'a Head) -> Option<&'a Region> {
    let started = Instant::now();
    let mut stats = stats();
    let limits = table.limits;
    let made = 'made: {
        if table.regions.get() >= limits.regions || table.bytes.get() >= limits.bytes {
            stats.capped += 1;
            break 'made None;
        }
        let Some(region) = gather(program, table, head, h) else {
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
        let units: u64 = region.entries.iter().map(|e| u64::from(e.len)).sum();
        let per_unit = 16 * saves(region.entries.len() as u64, units) / units.max(1);
        Some((code, per_unit))
    };
    let nanos = started.elapsed().as_nanos() as u64;
    stats.nanos += nanos;
    stats.most_nanos = stats.most_nanos.max(nanos);
    STATS.with(|s| s.set(stats));
    let (code, saves) = made?;
    let views = vec![j::View::EMPTY; code.views()].into_boxed_slice();
    let region = Region {
        code,
        saves,
        gain: Cell::new(0),
        runs: Cell::new(0),
        failures: Cell::new(0),
        units: Cell::new(0),
        given_up: Cell::new(false),
        scratch: RefCell::new(Scratch::new(views)),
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

/// An entry's native form, and the addresses that can follow it, each with
/// the depth of the stack there.
struct Lowered {
    entry: j::Entry,
    next: Vec<(usize, u8)>,
}

/// The depth [`attach`] gives the stack where it only asks which entries
/// have native forms and where they lead: deep enough for what an entry
/// takes, with room for what it pushes. A loop's entries get their own
/// depths, from 0 at the head, in [`closes`] and [`gather`].
const SOME_DEPTH: u8 = j::MOST_STACK as u8 / 2;

/// Finds the loops of `program` that may have native code and puts
/// [`FastOp::Native`] at the head of each. Runs after
/// [`crate::fuse::check`], on a program not yet shared. It allocates for
/// the loops it finds, not for each entry.
pub(crate) fn attach(program: &mut Compiled) {
    program.native = Native {
        table: None,
        entries: Rc::new(RefCell::new(program.fast.clone())),
    };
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
    let earn = EARN.with(Cell::get);
    // Each jump back, as (head, from), between entries with native forms.
    let mut back = Vec::new();
    for pc in 0..program.fast.len() {
        goes_to(program, pc, SOME_DEPTH, &mut |to, _| {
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
        if !goes_to(program, head, 0, &mut |_, _| {}) {
            continue;
        }
        heads.push(Head {
            original: program.fast[head],
            pc: head,
            end: from,
            of: 0,
            natively: false,
            live: Cell::new(true),
            point: Cell::new((0, 0)),
            prefill: Cell::new(0),
            countdown: Cell::new(hot.unwrap_or(HOT_AFTER)),
            declines: Cell::new(0),
            pace: Cell::new(Pace::default()),
            code: OnceCell::new(),
        });
    }
    // A head whose loop cannot come back to it natively would only add a
    // call to each iteration of its loop. A loop that comes back only
    // through resume points is entered once for each of them in an
    // iteration, so it must hold enough to earn those calls: the rule
    // `Native::enter` applies to what a region did, applied here to
    // what the loop could do at most, before it costs a compilation.
    let (mut tried, mut queue) = (Vec::new(), VecDeque::new());
    let mut found = Vec::new();
    heads.retain_mut(|h| {
        let (natively, most, entries) = closes(program, h, &mut tried, &mut queue, None);
        h.natively = natively;
        if natively {
            h.countdown
                .set(hot.unwrap_or_else(|| hot_after(entries, most)));
            return true;
        }
        // It leaves native code at least once in each iteration, so it is
        // entered at least twice, and can save at most what all its
        // entries save.
        found.clear();
        let (back, most, entries) = closes(program, h, &mut tried, &mut queue, Some(&mut found));
        h.countdown
            .set(hot.unwrap_or_else(|| hot_after(entries, most)));
        back && (!earn || most as i64 >= ENTER_COST * 2)
    });
    heads.truncate(limits.heads);
    let loops = heads.len();
    for (i, h) in heads.iter_mut().enumerate() {
        h.of = i as u32;
    }
    // The resume points of each loop, the shortest loops first, so that
    // an entry of two loops resumes the inner one. An address has one
    // record.
    let mut inner_first: Vec<usize> = (0..loops).collect();
    inner_first.sort_by_key(|&i| heads[i].end - heads[i].pc);
    let mut taken: Vec<usize> = heads.iter().map(|h| h.pc).collect();
    for i in inner_first {
        found.clear();
        closes(program, &heads[i], &mut tried, &mut queue, Some(&mut found));
        for &pc in &found {
            if heads.len() >= limits.heads {
                break;
            }
            if taken.contains(&pc) {
                continue;
            }
            taken.push(pc);
            heads.push(Head {
                original: program.fast[pc],
                pc,
                end: pc,
                of: i as u32,
                natively: false,
                live: Cell::new(false),
                point: Cell::new((0, 0)),
                prefill: Cell::new(0),
                countdown: Cell::new(0),
                declines: Cell::new(0),
                pace: Cell::new(Pace::default()),
                code: OnceCell::new(),
            });
        }
    }
    for (i, h) in heads.iter().enumerate() {
        // Fewer than `MOST_HEADS`, so the index fits.
        h.stand(&program.native.entries, i as u32, h.live.get());
    }
    stats.candidates += loops as u64;
    stats.attach_nanos += started.elapsed().as_nanos() as u64;
    STATS.with(|s| s.set(stats));
    if !heads.is_empty() {
        program.native.table = Some(Rc::new(Table {
            heads: heads.into(),
            limits,
            earn,
            regions: Cell::new(0),
            bytes: Cell::new(0),
            aside: Cell::new(None),
        }));
    }
}

/// Whether the entry at `pc` has a native form with the stack `depth`
/// deep, calling `to` with each address that can follow it, and the depth
/// there, if it has. It allocates nothing: what [`lower`] would make of the
/// entry, but for its list of steps.
fn goes_to(program: &Compiled, pc: usize, depth: u8, to: &mut dyn FnMut(usize, u8)) -> bool {
    let p = Places {
        globals: program.globals.len(),
        constants: &program.constants,
    };
    let Some(fast) = program.fast.get(pc) else {
        return false;
    };
    match shape(program, &p, fast.op, pc, depth) {
        None => false,
        Some(Shape::Step(step, next)) => {
            to(next, depth);
            if let Some(j::Step::Jump { target, .. }) = step {
                to(target as usize, depth);
            }
            true
        }
        Some(Shape::For(_, [cont, exit])) => {
            to(cont, depth);
            to(exit, depth);
            true
        }
        Some(Shape::Chain(micro, next)) => {
            let Some(out) = chain_depth(&p, micro, depth) else {
                return false;
            };
            to(next, out);
            for m in micro {
                if let Some(j::Step::Jump { target, .. }) = lower_micro(&p, m) {
                    to(target as usize, depth);
                }
            }
            true
        }
        Some(Shape::Stack(form, next)) => {
            to(next, form.out);
            if let Some(target) = form.jump {
                to(target as usize, form.out);
            }
            true
        }
    }
}

/// The depth of the stack after a chain's steps, from `depth` before them,
/// if each has a native form. Only a chain's last steps push
/// (`fuse::chain`), so its jumps and commits see the depth it starts at;
/// a chain made otherwise has no native form.
fn chain_depth(p: &Places, micro: &[Micro], depth: u8) -> Option<u8> {
    let mut out = depth;
    for m in micro {
        match m {
            Micro::Push(a) => {
                p.operand(*a)?;
                out = out
                    .checked_add(1)
                    .filter(|&d| usize::from(d) <= j::MOST_STACK)?;
            }
            _ if out != depth => return None,
            m => {
                lower_micro(p, m)?;
            }
        }
    }
    Some(out)
}

/// Looks at the address `to`, reached with the stack `depth` deep, for
/// [`closes`] and [`gather`]: whether it is new, and `None` if it was
/// reached before at another depth, which native code cannot follow.
fn reach(tried: &mut Vec<(usize, u8)>, to: usize, depth: u8) -> Option<bool> {
    match tried.iter().find(|t| t.0 == to) {
        Some(&(_, before)) if before == depth => Some(false),
        Some(_) => None,
        None => {
            tried.push((to, depth));
            Some(true)
        }
    }
}

/// Where the call at `pc` leads, with the stack `depth` deep before it, and
/// the depth there: a host command or a builtin that is not pure, which
/// the interpreter makes (`run_fast`), takes its `argc` arguments off the
/// stack and leaves as many results as `want` says, or raises an error
/// (`host_call`, `push_results`). `None` for any other entry.
fn call_after(program: &Compiled, pc: usize, depth: u8) -> Option<(usize, u8)> {
    let fast = program.fast.get(pc).filter(|f| f.len > 0)?;
    let (argc, want) = match fast.op {
        FastOp::Host { argc, want, .. } | FastOp::Call { argc, want, .. } => (argc, want),
        _ => return None,
    };
    let results = u8::try_from(want.count()).ok()?;
    let out = depth.checked_sub(argc)?.checked_add(results)?;
    (usize::from(out) <= j::MOST_STACK).then_some((pc + usize::from(fast.len), out))
}

/// Whether the stack at `pc` is as deep as at the loop's head, `head`,
/// whatever led there: at the start of a statement, and at a jump to one
/// or to the head (a NEXT's or a WEND's jump back, an ELSE's jump over),
/// which changes nothing on the stack.
/// `op` is the entry there.
fn level(program: &Compiled, head: usize, pc: usize, op: Option<FastOp>) -> bool {
    let starts = |pc: usize| program.starts.get(pc) == Some(&true);
    match op {
        _ if starts(pc) => true,
        Some(FastOp::Jump(to)) => to as usize == head || starts(to as usize),
        _ => false,
    }
}

/// The most calls in a row that [`closes`] and [`gather`] follow to a
/// resume point.
const CALLS_IN_A_ROW: usize = 4;

/// Whether the region [`gather`] would make for head `h` comes back to the
/// head, found as `gather` finds its entries, but without lowering them,
/// what the entries it looked at save over the interpreter if each runs
/// once ([`saves`]), and how many they are. Without `resumes`, only
/// through entries with native forms. With it, also through calls to the
/// entries after them and on from statements not reached: it lists those
/// entries, the loop's resume points, and looks at the whole loop. `tried` and `queue` are its
/// scratch space, kept from head to head.
fn closes(
    program: &Compiled,
    h: &Head,
    tried: &mut Vec<(usize, u8)>,
    queue: &mut VecDeque<(usize, u8)>,
    mut resumes: Option<&mut Vec<usize>>,
) -> (bool, u64, u64) {
    let (head, end) = (h.pc, h.end);
    tried.clear();
    queue.clear();
    tried.push((head, 0));
    queue.push_back((head, 0));
    let native = |pc: usize, depth: u8| goes_to(program, pc, depth, &mut |_, _| {});
    let (mut entries, mut back, mut apart) = (0, false, false);
    let mut units = 0;
    let through_calls = resumes.is_some();
    // Where to look for the next statement to start from.
    let mut scan = head;
    loop {
        let Some((pc, depth)) = queue.pop_front() else {
            if !through_calls || h.natively {
                break;
            }
            // What the walk has not reached lies behind entries the
            // interpreter keeps. The next statement there starts with the
            // stack as deep as at the head, so the code can be entered
            // again at it: a resume point too.
            let op = |pc: usize| program.fast.get(pc).map(|f| f.op);
            let starts = |pc: &usize| level(program, head, *pc, op(*pc));
            let fresh = |pc: &usize| !tried.iter().any(|t| t.0 == *pc) && native(*pc, 0);
            let room = entries + 1 < MOST_ENTRIES;
            let next = (scan..=end).filter(|_| room).filter(starts).find(fresh);
            let Some(pc) = next else {
                break;
            };
            scan = pc + 1;
            tried.push((pc, 0));
            queue.push_back((pc, 0));
            if let Some(resumes) = resumes.as_deref_mut() {
                resumes.push(pc);
            }
            continue;
        };
        entries += 1;
        units += saves(1, program.fast.get(pc).map_or(0, |f| u64::from(f.len)));
        goes_to(program, pc, depth, &mut |mut to, mut depth| {
            let mut called = false;
            for _ in 0..CALLS_IN_A_ROW {
                if !through_calls {
                    break;
                }
                if !(head..=end).contains(&to) || native(to, depth) {
                    break;
                }
                let Some(after) = call_after(program, to, depth) else {
                    break;
                };
                ((to, depth), called) = (after, true);
            }
            back |= to == head;
            if !(head..=end).contains(&to) || entries + queue.len() >= MOST_ENTRIES {
                return;
            }
            let is_new = match reach(tried, to, depth) {
                Some(is_new) => is_new,
                None => {
                    apart = true;
                    return;
                }
            };
            if !native(to, depth) {
                return;
            }
            if is_new {
                queue.push_back((to, depth));
            }
            if let Some(resumes) = resumes.as_deref_mut().filter(|_| called && to != head) {
                resumes.push(to);
            }
        });
        if apart {
            return (false, units, entries as u64);
        }
        if back && resumes.is_none() {
            return (true, units, entries as u64);
        }
    }
    (back, units, entries as u64)
}

/// The region of loop `number`, head `h`: the entries with native forms
/// it reaches up to the last that goes back to the head, at most
/// [`MOST_ENTRIES`], also through calls to its resume points; `None` if
/// none of them goes back to the head, because a region that does not
/// come back saves less than entering native code costs, or if an entry
/// is reached with the stack at two depths. Only the entries reached get
/// their native forms.
fn gather(program: &Compiled, table: &Table, number: u32, h: &Head) -> Option<j::Region> {
    let (head, end) = (h.pc, h.end);
    let first = lower(program, head, 0)?;
    // Entries looked at, with or without a native form.
    let mut tried = vec![(head, 0)];
    let mut queue = VecDeque::from([first]);
    let mut entries = Vec::new();
    let mut resumes = Vec::new();
    let mut closes = false;
    // Whether this loop's code can be entered at `pc`: `attach` put a
    // resume point of the loop there.
    let resumes_here = |pc: usize| {
        let mut records = table.heads.iter().enumerate();
        records.any(|(k, r)| r.pc == pc && r.of == number && k != number as usize)
    };
    let mut scan = head;
    loop {
        let Some(l) = queue.pop_front() else {
            // As in `closes`: on from the next statement that has a
            // resume point of this loop and has not been reached.
            let op = |pc: usize| program.fast.get(pc).map(|f| f.op);
            let starts = |pc: &usize| level(program, head, *pc, op(*pc));
            let fresh = |pc: &usize| !tried.iter().any(|t| t.0 == *pc) && resumes_here(*pc);
            let room = entries.len() + 1 < MOST_ENTRIES;
            let next = (scan..=end).filter(|_| room).filter(starts).find(fresh);
            let Some(pc) = next else {
                break;
            };
            scan = pc + 1;
            tried.push((pc, 0));
            if let Some(l) = lower(program, pc, 0) {
                queue.push_back(l);
                resumes.push(u32::try_from(pc).ok()?);
            }
            continue;
        };
        entries.push(l.entry);
        for &(to, depth) in &l.next {
            let (mut to, mut depth, mut called) = (to, depth, false);
            let mut lowered = None;
            for _ in 0..=CALLS_IN_A_ROW {
                if !(head..=end).contains(&to) {
                    break;
                }
                lowered = lower(program, to, depth);
                if lowered.is_some() {
                    break;
                }
                let Some(after) = call_after(program, to, depth) else {
                    break;
                };
                ((to, depth), called) = (after, true);
            }
            // A call leads back into the code only where it can be
            // entered: at the head or at a resume point.
            let enters = !called || to == head || resumes_here(to);
            closes |= to == head && enters;
            if !(head..=end).contains(&to) || !enters {
                continue;
            }
            if entries.len() + queue.len() >= MOST_ENTRIES {
                break;
            }
            let is_new = reach(&mut tried, to, depth)?;
            let Some(l) = lowered else {
                continue;
            };
            if is_new {
                queue.push_back(l);
            }
            if called && to != head && !resumes.contains(&(to as u32)) {
                resumes.push(u32::try_from(to).ok()?);
            }
        }
    }
    // An entry point must be an entry: one past the cap is none.
    resumes.retain(|&pc| entries.iter().any(|e| e.pc == pc));
    let viewer = Some(helpers::view_address());
    closes.then_some(j::Region {
        entries,
        resumes,
        viewer,
    })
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
    /// An entry that works on the stack, with steps from [`stack_form`],
    /// then on to the address.
    Stack(StackForm, usize),
}

/// What an entry that works on the stack leaves: the depth after it, the
/// address it may jump to, and whether it declines instead of failing.
#[derive(Clone, Copy)]
struct StackForm {
    out: u8,
    jump: Option<u32>,
    declines: bool,
}

/// The shape of entry `op` at `pc`, with the stack `depth` deep, if it has
/// a native form. An entry that costs nothing has none: a loop of such
/// entries would never use up the budget, and native code would not
/// return.
fn shape<'a>(
    program: &'a Compiled,
    p: &Places,
    op: FastOp,
    pc: usize,
    depth: u8,
) -> Option<Shape<'a>> {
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
        // The entries that work on numbers on the stack.
        F::Push(_)
        | F::Push2(..)
        | F::Store(_)
        | F::Swap
        | F::Reverse(_)
        | F::JumpIfFalse(_)
        | F::JumpIfTrue(_)
        | F::Builtin { .. }
        | F::Unary(_)
        | F::Truthy
        | F::Binary(_)
        | F::Swapped(_)
        | F::SwappedStore(..)
        | F::Vars { .. }
        | F::Under { .. }
        | F::UnderStore { .. }
        | F::Index1Vars { .. }
        | F::Index1Nested { .. }
        | F::StoreIndex1Vars { .. }
        | F::StoreIndex1Nested { .. } => Some(Shape::Stack(stack_form(p, op, depth, None)?, after)),
        // PROTOTYPE LIMIT: these call out to the interpreter, push
        // something that is not a number (`Str`, `CallIdx` from the VM's
        // state), or take an array from the stack, where native code
        // keeps only numbers; a FOR's NEXT whose TO or STEP is one of its
        // own slots reads them in an order native code does not keep.
        F::ForNext { apart: false, .. }
        | F::Slow
        | F::On { .. }
        | F::Gosub(_)
        | F::Return
        | F::CallDef { .. }
        | F::CallArgs { .. }
        | F::ReturnValue
        | F::Call { .. }
        | F::Host { .. }
        | F::Str(_)
        | F::CallIdx
        | F::CallbackNext(_)
        | F::CallChain { .. }
        | F::Index1
        | F::Index2
        | F::StoreIndex1
        | F::StoreIndex2 => None,
        // A head: [`lower`] looks at the entry it replaced instead.
        F::Native(_) => None,
    }
}

/// The steps of the entry `op`, which works on the stack, `depth` deep
/// before it, added to `steps` if given; `None` if it has no native form
/// there: it takes more than the stack holds above the head's depth, or
/// goes past [`j::MOST_STACK`]. Stack value `k` is the number at depth `k`
/// counted from the head's stack. The interpreter's entries of these kinds
/// change nothing when they cannot do their work, and neither do these
/// steps: each checks before it writes.
fn stack_form(
    p: &Places,
    op: FastOp,
    depth: u8,
    mut steps: Option<&mut Vec<j::Step>>,
) -> Option<StackForm> {
    use FastOp as F;
    use j::Dest::Stack as To;
    use j::Operand::Stack as At;
    let most = j::MOST_STACK as u8;
    // The value `n` from the top, and the depth after pushing `n`.
    let below = |n: u8| depth.checked_sub(n);
    let above = |n: u8| depth.checked_add(n).filter(|&d| d <= most);
    let mut add = |step: j::Step| {
        if let Some(steps) = steps.as_deref_mut() {
            steps.push(step);
        }
    };
    let binary = |op: BinaryOp, a: j::Operand, b: j::Operand, to: j::Dest| {
        Some(j::Step::Binary {
            op: bin_op(op)?,
            a,
            b,
            to,
        })
    };
    let mv = |from: j::Operand, to: j::Dest| j::Step::Move { from, to };
    let hidden = (j::Operand::Hidden(0), j::Dest::Hidden(0));
    let (mut jump, mut declines) = (None, false);
    let out = match op {
        F::Push(a) => {
            let out = above(1)?;
            add(mv(p.operand(a)?, To(depth)));
            declines = true;
            out
        }
        F::Push2(a, b) => {
            let out = above(2)?;
            add(mv(p.operand(a)?, To(depth)));
            add(mv(p.operand(b)?, To(depth + 1)));
            declines = true;
            out
        }
        F::Store(to) => {
            let top = below(1)?;
            add(mv(At(top), p.dest(to)?));
            top
        }
        F::Swap | F::Reverse(_) => {
            let count = match op {
                F::Reverse(n) => u8::try_from(n).ok()?,
                _ => 2,
            };
            let low = below(count)?;
            for k in 0..count / 2 {
                let (a, b) = (low + k, depth - 1 - k);
                add(mv(At(a), hidden.1));
                add(mv(At(b), To(a)));
                add(mv(hidden.0, To(b)));
            }
            depth
        }
        F::JumpIfFalse(target) | F::JumpIfTrue(target) => {
            let top = below(1)?;
            add(j::Step::Depth(top));
            add(j::Step::Jump {
                cond: j::Cond::Truth(At(top)),
                target,
                when: matches!(op, F::JumpIfTrue(_)),
            });
            jump = Some(target);
            top
        }
        F::Unary(op) => {
            let top = below(1)?;
            add(j::Step::Unary {
                op: un_op(op),
                a: At(top),
                to: To(top),
            });
            depth
        }
        F::Truthy => {
            let top = below(1)?;
            add(j::Step::Unary {
                op: j::UnOp::Truthy,
                a: At(top),
                to: To(top),
            });
            depth
        }
        F::Binary(op) => {
            let (l, r) = (below(2)?, below(1)?);
            add(binary(op, At(l), At(r), To(l))?);
            r
        }
        F::Swapped(op) => {
            let (l, r) = (below(2)?, below(1)?);
            add(binary(op, At(r), At(l), To(l))?);
            r
        }
        F::SwappedStore(op, to) => {
            let (l, r) = (below(2)?, below(1)?);
            add(binary(op, At(r), At(l), p.dest(to)?)?);
            l
        }
        F::Vars { op, a, b } => {
            let out = above(1)?;
            add(binary(op, p.operand(a)?, p.operand(b)?, To(depth))?);
            out
        }
        F::Under { op, a } => {
            let top = below(1)?;
            add(binary(op, p.operand(a)?, At(top), To(top))?);
            depth
        }
        F::UnderStore { op, a, to } => {
            let top = below(1)?;
            add(binary(op, p.operand(a)?, At(top), p.dest(to)?)?);
            top
        }
        F::Index1Vars { base, i } => {
            let out = above(1)?;
            add(j::Step::Load {
                array: array(p, base)?,
                index: j::Index::One(p.operand(i)?),
                to: To(depth),
            });
            out
        }
        F::Index1Nested { base, inner, i } => {
            let out = above(1)?;
            add(j::Step::Load {
                array: array(p, inner)?,
                index: j::Index::One(p.operand(i)?),
                to: hidden.1,
            });
            add(j::Step::Load {
                array: array(p, base)?,
                index: j::Index::One(hidden.0),
                to: To(depth),
            });
            out
        }
        F::StoreIndex1Vars { base, i } => {
            let top = below(1)?;
            add(j::Step::Store {
                array: array(p, base)?,
                index: j::Index::One(p.operand(i)?),
                value: At(top),
            });
            top
        }
        F::StoreIndex1Nested { base, inner, i } => {
            let top = below(1)?;
            add(j::Step::Load {
                array: array(p, inner)?,
                index: j::Index::One(p.operand(i)?),
                to: hidden.1,
            });
            add(j::Step::Store {
                array: array(p, base)?,
                index: j::Index::One(hidden.0),
                value: At(top),
            });
            top
        }
        F::Builtin { id, argc } => {
            if !crate::builtins::is_pure_call(id, usize::from(argc)) {
                return None;
            }
            let first = below(argc)?;
            let mut operands = [At(0); 3];
            for (k, operand) in operands.iter_mut().enumerate().take(usize::from(argc)) {
                *operand = At(first + k as u8);
            }
            add(pure_call(
                id,
                operands.get(..usize::from(argc))?,
                To(first),
            )?);
            first + 1
        }
        _ => return None,
    };
    // A jump is the entry's last step and has set the depth before it.
    if jump.is_none() {
        add(j::Step::Depth(out));
    }
    Some(StackForm {
        out,
        jump,
        declines,
    })
}

/// The native form of the entry at `pc`, with the stack `depth` deep, if
/// it has one: for a head, of the entry it replaced.
fn lower(program: &Compiled, pc: usize, depth: u8) -> Option<Lowered> {
    let p = Places {
        globals: program.globals.len(),
        constants: &program.constants,
    };
    let fast = program.fast.get(pc)?;
    let op = fast.op;
    let at = |pc: usize| u32::try_from(pc).ok();
    let entry = |declines: bool, body: j::Body| {
        Some(j::Entry {
            pc: at(pc)?,
            len: u32::from(fast.len),
            depth,
            declines,
            body,
        })
    };
    // The depth at `next`, and at the targets of the steps' jumps.
    let (steps, next, out, at_jumps, declines) = match shape(program, &p, op, pc, depth)? {
        Shape::Step(step, next) => (
            step.into_iter().collect::<Vec<_>>(),
            next,
            depth,
            depth,
            false,
        ),
        Shape::For(body, next) => {
            return Some(Lowered {
                entry: entry(false, body)?,
                next: next.map(|to| (to, depth)).to_vec(),
            });
        }
        Shape::Chain(micro, next) => {
            let out = chain_depth(&p, micro, depth)?;
            let mut steps = Vec::with_capacity(micro.len());
            let mut pushed = depth;
            for m in micro {
                match m {
                    Micro::Push(a) => {
                        steps.push(j::Step::Move {
                            from: p.operand(*a)?,
                            to: j::Dest::Stack(pushed),
                        });
                        pushed += 1;
                    }
                    m => steps.push(lower_micro(&p, m)?),
                }
            }
            steps.push(j::Step::Depth(out));
            (steps, next, out, depth, false)
        }
        Shape::Stack(form, next) => {
            let mut steps = Vec::new();
            stack_form(&p, op, depth, Some(&mut steps))?;
            (steps, next, form.out, form.out, form.declines)
        }
    };
    let mut ahead = vec![(next, out)];
    ahead.extend(steps.iter().filter_map(|s| match s {
        j::Step::Jump { target, .. } => Some((*target as usize, at_jumps)),
        _ => None,
    }));
    let body = j::Body::Steps {
        steps,
        next: at(next)?,
    };
    Some(Lowered {
        entry: entry(declines, body)?,
        next: ahead,
    })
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
        // A chain's pushes need the depth: [`lower`] and [`chain_depth`]
        // take them.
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
        let mut ctx = j::Ctx::new(
            [table.as_mut_ptr().cast(), empty.as_mut_ptr().cast()],
            0,
            10,
            views.as_mut_ptr(),
        );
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
                depth: 0,
                declines: false,
                body: j::Body::Steps { steps, next: 100 },
            }],
            resumes: Vec::new(),
            viewer: Some(helpers::view_address()),
        };
        j::compile(&region, &layout()).expect("compiles")
    }

    /// Runs `code` on `table` with a budget of 10: the status, `pc` and the
    /// budget left.
    fn run_on(code: &j::Code, table: &mut [Value]) -> (u32, u64, u64) {
        assert!(code.need()[0] <= table.len() && code.need()[1] == 0);
        let mut views = vec![j::View::EMPTY; code.views()];
        let mut ctx = j::Ctx::new(
            [table.as_mut_ptr().cast(), std::ptr::null_mut()],
            0,
            10,
            views.as_mut_ptr(),
        );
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
            units: Cell::new(0),
            saves: 0,
            gain: Cell::new(0),
            given_up: Cell::new(false),
            scratch: RefCell::new(Scratch::new(views.into_boxed_slice())),
        };
        assert!(empty_views(&region(Vec::new())).is_none());
        let r = region(vec![dirty; 2]);
        let scratch = empty_views(&r).expect("enough views");
        assert!(scratch.views.iter().all(|v| *v == j::View::EMPTY));
        assert!(empty_views(&r).is_none(), "borrowed");
        drop(scratch);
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
        let mut ctx = j::Ctx::new([std::ptr::null_mut(); 2], 0, 10, std::ptr::null_mut());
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

    /// A resume point takes the numbers its code expects off the stack and
    /// runs on from its entry. With a stack of another depth than the
    /// lowering worked out, or anything but a number where it expects
    /// one, it leaves the stack alone and hands back the entry it
    /// replaced.
    #[test]
    fn a_resume_point_takes_only_the_stack_it_expects() {
        if !j::SUPPORTED {
            return;
        }
        let mut host = crate::host::TextHost::default();
        // Enough work between the calls for the region to earn them.
        let source = "DIM M%[400]\nFOR I=1 TO 300\nB=B+I*3:C=C+B*2:D=D+C-B:E=E+D*2-C\n\
                      F=F+E-D*3:G=G+F*2-E:H=H+G-F\nA=POP(M%)+7\nNEXT";
        let program = crate::compile(source, &host).expect("compiles");
        set_hot_after(1);
        let mut vm = crate::vm::Vm::new(program);
        set_hot_after(HOT_AFTER);
        while let Ok(crate::vm::Status::Running) = vm.run(&mut host, 1_000_000) {}
        let program = vm.program();
        let table = program.native.table.as_deref().expect("a table");
        assert_eq!((program.native.heads(), program.native.regions()), (1, 1));
        // The entry after POP, which takes the 7 pushed before the call
        // and the call's result: two stack values.
        let region = table.heads[0].code.get().expect("the loop's code");
        let depth_at = |pc: usize| region.code.point(pc as u32).map(|p| p.1);
        let (at, head) = (program.native.entries().iter().enumerate())
            .find_map(|(pc, f)| match f.op {
                FastOp::Native(k) if depth_at(pc) == Some(2) => Some((pc, k)),
                _ => None,
            })
            .expect("a resume point that takes two values");
        assert_ne!(table.heads[head as usize].of, head);
        let places = crate::fuse::global_places(&program);
        let below = Value::str("BELOW");
        // `Value` has no `==`: values are compared as they print.
        let show = |v: &[Value]| format!("{v:?}");
        let enter = |top: Value, above: usize| {
            let mut globals = vec![Value::Int(0); places];
            let mut locals = Vec::new();
            let mut vars = Vars::new(&mut globals, &mut locals, places);
            let mut stack = vec![below.clone(), Value::Int(7), top];
            let runs = program.native.runs();
            let native = &program.native;
            let on = Stack {
                values: &mut stack,
                above: |_: &[Value]| above,
            };
            let got = native.enter(&program, head, &mut vars, on, at, 1000);
            let entered = !matches!(got, Entered::Declined);
            assert_eq!(native.runs() - runs, u64::from(entered));
            (entered, stack, globals)
        };
        let a = (program.globals.iter())
            .position(|g| g.name == "A")
            .expect("A");
        // The number is taken, 7 added and stored; what the loop pushes
        // before its next call is handed back above what was below.
        let (entered, stack, globals) = enter(Value::Int(5), 2);
        assert!(entered);
        assert_eq!(show(&globals[a..=a]), show(&[Value::Int(12)]));
        assert_eq!(show(&stack[..1]), show(std::slice::from_ref(&below)));
        assert!(stack[1..].iter().all(|v| matches!(v, Value::Int(_))));
        for (top, above) in [
            (Value::Int(5), 1),
            (Value::Int(5), 3),
            (Value::str("S"), 2),
            (Value::Default, 2),
        ] {
            let (entered, stack, globals) = enter(top.clone(), above);
            assert!(!entered, "{top:?} {above}");
            assert_eq!(show(&stack), show(&[below.clone(), Value::Int(7), top]));
            assert_eq!(show(&globals[a..=a]), show(&[Value::Int(0)]));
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
        let at = (program.native.entries().iter())
            .position(|f| matches!(f.op, FastOp::Native(_)))
            .expect("a head");
        let FastOp::Native(head) = program.native.entries()[at].op else {
            unreachable!("found above");
        };
        let len = u64::from(program.fast[at].len);
        let places = crate::fuse::global_places(&program);
        let mut globals = vec![Value::Int(0); places];
        let mut locals = Vec::new();
        let mut vars = Vars::new(&mut globals, &mut locals, places);
        let mut stack = Vec::new();
        let got = {
            let stack = Stack {
                values: &mut stack,
                above: |_: &[Value]| 0,
            };
            (program.native).enter(&program, head, &mut vars, stack, at, len - 1)
        };
        assert!(matches!(got, Entered::Declined));
        assert!(!matches!(program.fast[at].op, FastOp::Native(_)));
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

    /// A region that leaves in every iteration before an entry that
    /// declines (`DEC M%[K]` pushes its array) is given up once it has
    /// run too little of the program per call, without a failure. The
    /// same loop with more work before that entry earns its calls and is
    /// entered once per iteration to its end. Both print what the
    /// interpreter prints.
    #[test]
    fn a_region_must_earn_its_calls() {
        if !j::SUPPORTED {
            return;
        }
        let run = |source: &str, native: bool| {
            let mut host = crate::host::TextHost::default();
            let program = crate::compile(source, &host).expect("compiles");
            set_enabled(native);
            set_hot_after(1);
            let mut vm = crate::vm::Vm::new(program);
            set_enabled(true);
            set_hot_after(HOT_AFTER);
            while let Ok(crate::vm::Status::Running) = vm.run(&mut host, 1_000_000) {}
            let native = &vm.program().native;
            (host.output, native.runs(), native.failures())
        };
        let idle = "DIM M%[8]\nFOR I=1 TO 300\nDEC M%[I AND 7]\nNEXT\n?M%[1],M%[7]";
        let busy = "DIM M%[8]\nFOR I=1 TO 300\nA=A+I*3:B=B+A*2:C=C+B-A:D=D+C*2-B\n\
                    DEC M%[I AND 7]\nNEXT\n?M%[1],M%[7],D";
        let before = stats();
        let (shown, runs, failures) = run(idle, true);
        assert_eq!(shown, run(idle, false).0);
        assert_eq!((runs, failures), (EARN_AFTER, 0));
        assert_eq!(stats().given_up - before.given_up, 1);
        let (shown, runs, failures) = run(busy, true);
        assert_eq!(shown, run(busy, false).0);
        assert_eq!((runs, failures), (300, 0));
        assert_eq!(stats().given_up - before.given_up, 1);
    }

    /// An entry that costs nothing has no native form.
    #[test]
    fn entries_that_cost_nothing_are_not_lowered() {
        let host = crate::host::TextHost::default();
        let mut program = crate::compile(LOOPS[0], &host).expect("compiles");
        let pcs: Vec<usize> = (0..program.fast.len())
            .filter(|&pc| lower(&program, pc, SOME_DEPTH).is_some())
            .collect();
        assert!(!pcs.is_empty());
        for &pc in &pcs {
            program.fast[pc].len = 0;
            assert!(lower(&program, pc, SOME_DEPTH).is_none(), "{pc}");
            assert!(!goes_to(&program, pc, SOME_DEPTH, &mut |_, _| {}), "{pc}");
        }
    }

    /// What [`attach`] asks of an entry without lowering it is at least as
    /// much as [`lower`] gives, with the same addresses to continue to.
    #[test]
    fn heads_are_found_for_every_entry_that_lowers() {
        let mut lowered = 0;
        for source in LOOPS {
            let host = crate::host::TextHost::default();
            let program = crate::compile(source, &host).expect("compiles");
            for pc in 0..program.fast.len() {
                for depth in [0, 1, 2, SOME_DEPTH, j::MOST_STACK as u8] {
                    let mut next = Vec::new();
                    let may = goes_to(&program, pc, depth, &mut |to, d| next.push((to, d)));
                    let l = lower(&program, pc, depth);
                    assert_eq!(may, l.is_some(), "{source} {pc} {depth}");
                    if let Some(l) = l {
                        lowered += 1;
                        assert_eq!(next, l.next, "{source} {pc} {depth}");
                        assert_eq!(l.entry.depth, depth);
                    }
                }
            }
        }
        assert!(lowered > 10, "{lowered}");
    }
}
