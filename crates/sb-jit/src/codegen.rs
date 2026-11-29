//! A [`Region`] in Cranelift's IR, compiled.
//!
//! Each value a step works on is an integer, a real, or one whose kind is
//! known only when the code runs ([`Val::Dyn`]). Such a value has its tag
//! and both an `i32` and an `f64` reading of its payload, and the tag says
//! which reading counts. An operator on values of unknown kind tests the
//! tags and takes an integer or a real path, which meet again after it.

use std::collections::{BTreeMap, HashMap};
use std::mem::{offset_of, size_of};

use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    self, AbiParam, Block, BlockArg, InstBuilder, MemFlagsData, Signature, UserFuncName, Value,
    types,
};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};

use crate::{
    Arg, BinOp, Body, Code, Cond, Ctx, Dest, Entry, HELPER_OK, Index, Layout, MOST_STACK,
    MOST_VIEWS, Number, Operand, Place, Region, SUPPORTED, Step, UnOp, View, exec,
};

thread_local! {
    /// Making the target's description takes longer than compiling a small
    /// region, so each thread makes it once.
    static ISA: Result<OwnedTargetIsa, String> = make_isa();
}

fn make_isa() -> Result<OwnedTargetIsa, String> {
    let mut flags = settings::builder();
    let set = |flags: &mut settings::Builder, name: &str, value: &str| {
        flags.set(name, value).map_err(|e| format!("{name}: {e}"))
    };
    set(&mut flags, "opt_level", "speed")?;
    set(&mut flags, "unwind_info", "false")?;
    let verify = if cfg!(debug_assertions) {
        "true"
    } else {
        "false"
    };
    set(&mut flags, "enable_verifier", verify)?;
    // The host's baseline: the same instructions on every machine of the
    // architecture, regardless of the extensions it has.
    let builder = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .map_err(|e| format!("no Cranelift backend for this machine: {e}"))?;
    builder
        .finish(settings::Flags::new(flags))
        .map_err(|e| format!("{e}"))
}

/// Makes this thread's description of the machine, which the first
/// [`compile`] would make otherwise, so that it can be timed separately.
pub fn prepare() -> Result<(), String> {
    if !SUPPORTED {
        return Err("no native code on this platform".into());
    }
    ISA.with(|isa| isa.as_ref().map(|_| ()).map_err(Clone::clone))
}

/// Compiles `region` for this machine, for values laid out as `layout`.
pub fn compile(region: &Region, layout: &Layout) -> Result<Code, String> {
    if !SUPPORTED {
        return Err("no native code on this platform".into());
    }
    check_layout(layout)?;
    ISA.with(|isa| {
        let isa = isa.as_ref().map_err(Clone::clone)?;
        let Built {
            func,
            need,
            views,
            view_places,
            points,
        } = build(region, layout, isa)?;
        let mut ctx = cranelift_codegen::Context::for_function(func);
        let compiled = ctx
            .compile(&**isa, &mut ControlPlane::default())
            .map_err(|e| format!("{:?}", e.inner))?;
        // Code with relocations would need patching to run where it lands.
        if !compiled.buffer.relocs().is_empty() {
            return Err("code with relocations".into());
        }
        let mem = exec::Mem::new(compiled.code_buffer())?;
        Ok(Code {
            mem,
            need,
            views,
            view_places,
            points,
        })
    })
}

fn check_layout(l: &Layout) -> Result<(), String> {
    let fits = |offset: u32, width: u32| offset.is_multiple_of(width) && offset + width <= l.size;
    let tags = [l.int_tag, l.real_tag];
    if !fits(l.int_offset, 4)
        || !fits(l.real_offset, 8)
        || l.size == 0
        || l.size > 64
        || tags.iter().any(|&t| t >= l.first_heap_tag)
        || l.int_tag == l.real_tag
    {
        return Err(format!("layout {l:?} not supported"));
    }
    Ok(())
}

/// A value a step works on.
#[derive(Clone, Copy)]
enum Val {
    Int(Value),
    Real(Value),
    /// Known only at run time. `numeric` once the tag is checked to be that
    /// of an integer or a real.
    Dyn {
        tag: Value,
        int: Value,
        real: Value,
        numeric: bool,
    },
}

/// Whether a value is an integer: known now, or at run time.
#[derive(Clone, Copy)]
enum Known {
    Yes,
    No,
    RunTime(Value),
}

struct Gen<'f, 'c> {
    b: FunctionBuilder<'f>,
    layout: &'c Layout,
    /// The pointer to the [`Ctx`], and the calling convention of helpers.
    ctx: Value,
    call_conv: CallConv,
    tables: [Value; 2],
    left: Variable,
    blocks: HashMap<u32, Block>,
    /// The depth of the stack at the start of each entry.
    depths: HashMap<u32, u8>,
    /// The depth of the stack where code is being made.
    depth: u8,
    /// Each stack value's tag and its two readings.
    slots: Vec<[Variable; 3]>,
    /// The ways out made so far, by whether they fail and by depth: each
    /// takes `pc` and `left`, writes the stack values below its depth to
    /// the `Ctx` and returns. In order, so that the same region always
    /// compiles to the same code.
    outs: BTreeMap<(bool, u8), Block>,
    need: [usize; 2],
    /// The pointer to the call's views, the view of each place that holds
    /// an array, and the helper that fills a view.
    views_at: Value,
    views: HashMap<Place, u32>,
    viewer: Option<usize>,
    hidden: HashMap<u8, Val>,
    /// The budget before the running entry.
    left_before: Value,
    restart: Restart,
}

/// An element being reached: see [`Gen::element_start`].
struct ElementAt {
    place: Value,
    view: Value,
    flat: Value,
    top: Block,
    miss: Block,
}

/// The point the interpreter continues from after a failure.
#[derive(Clone, Copy)]
struct Restart {
    pc: u32,
    /// The part of the entry's cost that is charged.
    charged: u32,
    /// The depth of the stack there.
    depth: u8,
    /// Whether the entry declines: a failure leaves before it instead.
    soft: bool,
}

/// What [`build`] makes of a region.
struct Built {
    func: ir::Function,
    need: [usize; 2],
    views: usize,
    view_places: Vec<Place>,
    points: Vec<(u32, u8)>,
}

/// Aligned and never trapping: every address is a table pointer plus an
/// offset below `need`. Nothing more is promised: no alias regions, and no
/// `readonly` or `can_move`, as native code writes the tables it reads.
const FLAGS: MemFlagsData = MemFlagsData::trusted();

// The offsets of the fields of `Ctx` that native code reads and writes.
const CTX_TABLES: [i32; 2] = [
    offset_of!(Ctx, tables) as i32,
    (offset_of!(Ctx, tables) + size_of::<*mut u8>()) as i32,
];
const CTX_PC: i32 = offset_of!(Ctx, pc) as i32;
const CTX_LEFT: i32 = offset_of!(Ctx, left) as i32;
const CTX_OUT_TAG: i32 = (offset_of!(Ctx, out) + offset_of!(Number, tag)) as i32;
const CTX_OUT_BITS: i32 = (offset_of!(Ctx, out) + offset_of!(Number, bits)) as i32;
const CTX_VIEWS: i32 = offset_of!(Ctx, views) as i32;
const CTX_ENTRY: i32 = offset_of!(Ctx, entry) as i32;
const CTX_DEPTH: i32 = offset_of!(Ctx, depth) as i32;
const CTX_FILLS: i32 = offset_of!(Ctx, fills) as i32;

/// The offsets of the tag and the payload of stack value `k` in the `Ctx`.
/// `k` is below [`MOST_STACK`], which the callers check.
fn ctx_stack(k: u8) -> (i32, i32) {
    let at = offset_of!(Ctx, stack) + usize::from(k) * size_of::<Number>();
    (
        (at + offset_of!(Number, tag)) as i32,
        (at + offset_of!(Number, bits)) as i32,
    )
}

// The fields of `View`.
const VIEW_DATA: i32 = offset_of!(View, data) as i32;
const VIEW_INTS: i32 = offset_of!(View, ints) as i32;
const VIEW_REALS: i32 = offset_of!(View, reals) as i32;
const VIEW_ROWS: i32 = offset_of!(View, rows) as i32;
const VIEW_COLS: i32 = offset_of!(View, cols) as i32;
const VIEW_FILLED: i32 = offset_of!(View, filled) as i32;

/// The two kinds of element, and the width of each.
#[derive(Clone, Copy)]
enum Width {
    Int,
    Real,
}

/// The real bounds of an index, both excluded: the reals that truncate
/// into an `i32`.
const INDEX_ABOVE: f64 = -2147483649.0;
const INDEX_BELOW: f64 = 2147483648.0;
/// The real bounds of a real stored into an array of `i32`s, both
/// included.
const STORED_LOWEST: f64 = -2147483648.0;
const STORED_HIGHEST: f64 = 2147483647.0;

fn build(region: &Region, layout: &Layout, isa: &OwnedTargetIsa) -> Result<Built, String> {
    let Some(head) = region.entries.first() else {
        return Err("empty region".into());
    };
    if region
        .entries
        .iter()
        .any(|e| usize::from(e.depth) > MOST_STACK)
    {
        return Err("stack too deep".into());
    }
    let ptr = isa.pointer_type();
    if ptr != types::I64 {
        return Err("64-bit targets only".into());
    }
    let call_conv = CallConv::triple_default(isa.triple());
    let mut sig = Signature::new(call_conv);
    sig.params.push(AbiParam::new(ptr));
    sig.returns.push(AbiParam::new(types::I32));
    let mut func = ir::Function::with_name_signature(UserFuncName::default(), sig);
    let mut fctx = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut func, &mut fctx);
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    let ctx = b.block_params(start)[0];
    let tables = [
        b.ins().load(ptr, FLAGS, ctx, CTX_TABLES[0]),
        b.ins().load(ptr, FLAGS, ctx, CTX_TABLES[1]),
    ];
    let left0 = b.ins().load(types::I64, FLAGS, ctx, CTX_LEFT);
    let views_at = b.ins().load(ptr, FLAGS, ctx, CTX_VIEWS);
    let left = b.declare_var(types::I64);
    b.def_var(left, left0);
    let (mut blocks, mut depths) = (HashMap::new(), HashMap::new());
    for e in &region.entries {
        if blocks.insert(e.pc, b.create_block()).is_some() {
            return Err(format!("two entries at {}", e.pc));
        }
        depths.insert(e.pc, e.depth);
    }
    // Every stack value has a number from the start, so that each path
    // to a use has one; a region reads only the ones it wrote or was
    // given.
    let mut slots = Vec::with_capacity(MOST_STACK);
    for _ in 0..MOST_STACK {
        let slot = [types::I8, types::I32, types::F64].map(|t| b.declare_var(t));
        let tag = b.ins().iconst(types::I8, i64::from(layout.int_tag));
        let int = b.ins().iconst(types::I32, 0);
        let real = b.ins().f64const(0.0);
        for (var, value) in slot.into_iter().zip([tag, int, real]) {
            b.def_var(var, value);
        }
        slots.push(slot);
    }
    // The entry points: the first entry, then the region's others. Each
    // takes the stack values of its depth from the `Ctx`. An index the
    // region does not have returns with the `Ctx` as it came.
    let mut points = vec![(head.pc, head.depth)];
    for &pc in &region.resumes {
        let Some(&depth) = depths.get(&pc) else {
            return Err(format!("no entry to resume at {pc}"));
        };
        if points.iter().any(|p| p.0 == pc) {
            return Err(format!("two entry points at {pc}"));
        }
        points.push((pc, depth));
    }
    let which = b.ins().load(types::I32, FLAGS, ctx, CTX_ENTRY);
    let mut switch = Switch::new();
    let mut stubs = Vec::new();
    for (i, &(pc, depth)) in points.iter().enumerate() {
        let stub = b.create_block();
        switch.set_entry(i as u128, stub);
        stubs.push((stub, pc, depth));
    }
    let none = b.create_block();
    switch.emit(&mut b, which, none);
    b.switch_to_block(none);
    let status = b.ins().iconst(types::I32, i64::from(crate::EXIT));
    b.ins().return_(&[status]);
    for (stub, pc, depth) in stubs {
        b.switch_to_block(stub);
        for k in 0..depth {
            let (tag_at, bits_at) = ctx_stack(k);
            let tag = b.ins().load(types::I32, FLAGS, ctx, tag_at);
            let bits = b.ins().load(types::I64, FLAGS, ctx, bits_at);
            let values = [
                b.ins().ireduce(types::I8, tag),
                b.ins().ireduce(types::I32, bits),
                b.ins().bitcast(types::F64, MemFlagsData::new(), bits),
            ];
            for (var, value) in slots[usize::from(k)].into_iter().zip(values) {
                b.def_var(var, value);
            }
        }
        b.ins().jump(blocks[&pc], &[]);
    }
    // The two ways out: stopped before an entry, or failed. Each takes
    // `pc`, `left` and the depth, from the blocks of `Gen::out`.
    let way_out = |b: &mut FunctionBuilder, status: u32| {
        let block = b.create_block();
        let pc = b.append_block_param(block, types::I64);
        let left = b.append_block_param(block, types::I64);
        let depth = b.append_block_param(block, types::I32);
        (block, pc, left, depth, status)
    };
    let exit = way_out(&mut b, crate::EXIT);
    let fail = way_out(&mut b, crate::FAIL);
    let mut g = Gen {
        b,
        layout,
        ctx,
        call_conv,
        tables,
        left,
        blocks,
        depths,
        depth: head.depth,
        slots,
        outs: BTreeMap::new(),
        need: [0; 2],
        views_at,
        views: HashMap::new(),
        viewer: region.viewer,
        hidden: HashMap::new(),
        left_before: left0,
        restart: Restart {
            pc: head.pc,
            charged: 0,
            depth: head.depth,
            soft: false,
        },
    };
    for e in &region.entries {
        g.entry(e)?;
    }
    for (&(fails, depth), &block) in &g.outs.clone() {
        g.b.switch_to_block(block);
        let [pc, left] = *g.b.block_params(block) else {
            return Err("a way out without its two values".into());
        };
        for k in 0..depth {
            let v = g.read(Operand::Stack(k))?;
            let (tag, bits) = g.number_words(v);
            let (tag_at, bits_at) = ctx_stack(k);
            g.b.ins().store(FLAGS, tag, ctx, tag_at);
            g.b.ins().store(FLAGS, bits, ctx, bits_at);
        }
        let depth = g.b.ins().iconst(types::I32, i64::from(depth));
        let to = if fails { fail.0 } else { exit.0 };
        let args = [pc, left, depth].map(BlockArg::Value);
        g.b.ins().jump(to, &args);
    }
    for (block, pc, left, depth, status) in [exit, fail] {
        g.b.switch_to_block(block);
        g.b.ins().store(FLAGS, pc, ctx, CTX_PC);
        g.b.ins().store(FLAGS, left, ctx, CTX_LEFT);
        g.b.ins().store(FLAGS, depth, ctx, CTX_DEPTH);
        let status = g.b.ins().iconst(types::I32, i64::from(status));
        g.b.ins().return_(&[status]);
    }
    g.b.seal_all_blocks();
    let (need, views) = (g.need, g.views.len());
    let mut view_places = vec![Place { table: 0, index: 0 }; views];
    for (&place, &slot) in &g.views {
        if let Some(at) = view_places.get_mut(slot as usize) {
            *at = place;
        }
    }
    g.b.finalize(isa.frontend_config());
    Ok(Built {
        func,
        need,
        views,
        view_places,
        points,
    })
}

fn int_cc(op: BinOp) -> IntCC {
    match op {
        BinOp::Eq => IntCC::Equal,
        BinOp::NotEq => IntCC::NotEqual,
        BinOp::Less => IntCC::SignedLessThan,
        BinOp::LessEq => IntCC::SignedLessThanOrEqual,
        BinOp::Greater => IntCC::SignedGreaterThan,
        _ => IntCC::SignedGreaterThanOrEqual,
    }
}

/// IEEE comparisons: false when either side is NaN, but for `!=`, which is
/// true (Cranelift's `ne` is "unordered or not equal").
fn float_cc(op: BinOp) -> FloatCC {
    match op {
        BinOp::Eq => FloatCC::Equal,
        BinOp::NotEq => FloatCC::NotEqual,
        BinOp::Less => FloatCC::LessThan,
        BinOp::LessEq => FloatCC::LessThanOrEqual,
        BinOp::Greater => FloatCC::GreaterThan,
        _ => FloatCC::GreaterThanOrEqual,
    }
}

impl Gen<'_, '_> {
    fn entry(&mut self, e: &Entry) -> Result<(), String> {
        let block = self.blocks[&e.pc];
        self.b.switch_to_block(block);
        // The same as in the interpreter: an entry that costs more than is
        // left is not started.
        let left = self.b.use_var(self.left);
        let len = self.b.ins().iconst(types::I64, i64::from(e.len));
        let over = self.b.ins().icmp(IntCC::UnsignedGreaterThan, len, left);
        let body = self.b.create_block();
        let pc = self.b.ins().iconst(types::I64, i64::from(e.pc));
        self.depth = e.depth;
        let out = self.out(false, e.depth);
        self.b.ins().brif(
            over,
            out,
            &[BlockArg::Value(pc), BlockArg::Value(left)],
            body,
            &[],
        );
        self.b.switch_to_block(body);
        let after = self.b.ins().isub(left, len);
        self.b.def_var(self.left, after);
        self.left_before = left;
        self.restart = Restart {
            pc: e.pc,
            charged: 0,
            depth: e.depth,
            soft: e.declines,
        };
        self.hidden.clear();
        match &e.body {
            Body::Steps { steps, next } => {
                for step in steps {
                    self.step(step)?;
                }
                self.goto(*next)?;
            }
            Body::ForNext {
                var,
                step,
                step_slot,
                to,
                to_slot,
                exit,
                cont,
            } => self.for_next(*var, *step, *step_slot, *to, *to_slot, *exit, *cont)?,
        }
        Ok(())
    }

    /// The way out for the stack at `depth`, failing or not: a block that
    /// takes `pc` and `left`. `build` fills it in.
    fn out(&mut self, fails: bool, depth: u8) -> Block {
        if let Some(&block) = self.outs.get(&(fails, depth)) {
            return block;
        }
        let block = self.b.create_block();
        self.b.append_block_param(block, types::I64);
        self.b.append_block_param(block, types::I64);
        self.outs.insert((fails, depth), block);
        block
    }

    /// Returns the destination of a jump to `pc`: its entry's block, which
    /// must start at the depth the stack has here, or out.
    fn target(&mut self, pc: u32) -> Result<(Block, Vec<BlockArg>), String> {
        if let Some(&block) = self.blocks.get(&pc) {
            if self.depths.get(&pc) != Some(&self.depth) {
                return Err(format!("entry {pc} reached at depth {}", self.depth));
            }
            return Ok((block, Vec::new()));
        }
        let out = self.out(false, self.depth);
        let pc = self.b.ins().iconst(types::I64, i64::from(pc));
        let left = self.b.use_var(self.left);
        Ok((out, vec![BlockArg::Value(pc), BlockArg::Value(left)]))
    }

    fn goto(&mut self, pc: u32) -> Result<(), String> {
        let (block, args) = self.target(pc)?;
        self.b.ins().jump(block, &args);
        Ok(())
    }

    /// The variables of stack value `k`.
    fn slot(&self, k: u8) -> Result<[Variable; 3], String> {
        let slot = self.slots.get(usize::from(k)).copied();
        slot.ok_or_else(|| format!("no stack value {k}"))
    }

    /// Fails when `cond` is true, and continues in a new block when not.
    fn fail_if(&mut self, cond: Value) {
        let Restart {
            pc,
            charged,
            depth,
            soft,
        } = self.restart;
        let pc = self.b.ins().iconst(types::I64, i64::from(pc));
        let left = self
            .b
            .ins()
            .iadd_imm_s(self.left_before, -i64::from(charged));
        let on = self.b.create_block();
        let args = [BlockArg::Value(pc), BlockArg::Value(left)];
        let out = self.out(!soft, depth);
        self.b.ins().brif(cond, out, &args, on, &[]);
        self.b.switch_to_block(on);
    }

    fn fail_unless(&mut self, cond: Value) {
        let not = self.b.ins().icmp_imm_s(IntCC::Equal, cond, 0);
        self.fail_if(not);
    }

    fn fail_always(&mut self) {
        let yes = self.b.ins().iconst(types::I8, 1);
        self.fail_if(yes);
    }

    /// The address of a place, noting what the code needs of its table.
    fn place(&mut self, p: Place) -> Result<(Value, i32), String> {
        let table = usize::from(p.table);
        if table > 1 {
            return Err(format!("no table {table}"));
        }
        let index = usize::try_from(p.index).map_err(|e| e.to_string())?;
        let offset = (index.checked_mul(self.layout.size as usize))
            .and_then(|o| i32::try_from(o).ok())
            .filter(|o| *o <= i32::MAX - 64)
            .ok_or("place too far")?;
        self.need[table] = self.need[table].max(index + 1);
        Ok((self.tables[table], offset))
    }

    /// The address of a place as a pointer, from [`Gen::place`].
    fn address(&mut self, p: Place) -> Result<Value, String> {
        let (base, at) = self.place(p)?;
        Ok(self.b.ins().iadd_imm_s(base, i64::from(at)))
    }

    fn read(&mut self, op: Operand) -> Result<Val, String> {
        Ok(match op {
            // Cranelift takes a narrow constant's bits zero-extended.
            Operand::Int(n) => Val::Int(self.b.ins().iconst(types::I32, i64::from(n as u32))),
            Operand::Real(x) => Val::Real(self.b.ins().f64const(x)),
            Operand::Hidden(k) => *self.hidden.get(&k).ok_or("hidden value read before made")?,
            Operand::Stack(k) => {
                let [tag, int, real] = self.slot(k)?.map(|var| self.b.use_var(var));
                Val::Dyn {
                    tag,
                    int,
                    real,
                    numeric: true,
                }
            }
            Operand::Place(p) => {
                let (base, at) = self.place(p)?;
                let l = self.layout;
                let tag = self.b.ins().load(types::I8, FLAGS, base, at);
                let int = (self.b.ins()).load(types::I32, FLAGS, base, at + l.int_offset as i32);
                let real = (self.b.ins()).load(types::F64, FLAGS, base, at + l.real_offset as i32);
                Val::Dyn {
                    tag,
                    int,
                    real,
                    numeric: false,
                }
            }
        })
    }

    fn is_tag(&mut self, tag: Value, want: u8) -> Value {
        self.b.ins().icmp_imm_s(IntCC::Equal, tag, i64::from(want))
    }

    /// The value, failing if it is not a number.
    fn expect_number(&mut self, v: Val) -> Val {
        match v {
            Val::Dyn {
                tag,
                int,
                real,
                numeric: false,
            } => {
                let i = self.is_tag(tag, self.layout.int_tag);
                let r = self.is_tag(tag, self.layout.real_tag);
                let either = self.b.ins().bor(i, r);
                self.fail_unless(either);
                Val::Dyn {
                    tag,
                    int,
                    real,
                    numeric: true,
                }
            }
            v => v,
        }
    }

    fn known_int(&mut self, v: Val) -> Known {
        match v {
            Val::Int(_) => Known::Yes,
            Val::Real(_) => Known::No,
            Val::Dyn { tag, .. } => Known::RunTime(self.is_tag(tag, self.layout.int_tag)),
        }
    }

    /// The integer, failing if it is not one.
    fn expect_int(&mut self, v: Val) -> Value {
        match v {
            Val::Int(x) => x,
            Val::Real(_) => {
                self.fail_always();
                self.b.ins().iconst(types::I32, 0)
            }
            Val::Dyn { tag, int, .. } => {
                let yes = self.is_tag(tag, self.layout.int_tag);
                self.fail_unless(yes);
                int
            }
        }
    }

    /// A number as a real, the same as `f64::from` converts an integer. Only
    /// for a value checked by [`Gen::expect_number`].
    fn real(&mut self, v: Val) -> Value {
        match v {
            Val::Int(x) => self.b.ins().fcvt_from_sint(types::F64, x),
            Val::Real(x) => x,
            Val::Dyn { tag, int, real, .. } => {
                let is = self.is_tag(tag, self.layout.int_tag);
                let from = self.b.ins().fcvt_from_sint(types::F64, int);
                self.b.ins().select(is, from, real)
            }
        }
    }

    /// A block where an integer and a real path meet, and its value.
    fn meeting(&mut self) -> (Block, Val) {
        let block = self.b.create_block();
        let tag = self.b.append_block_param(block, types::I8);
        let int = self.b.append_block_param(block, types::I32);
        let real = self.b.append_block_param(block, types::F64);
        let v = Val::Dyn {
            tag,
            int,
            real,
            numeric: true,
        };
        (block, v)
    }

    fn jump_real(&mut self, to: Block, x: Value) {
        let tag = self
            .b
            .ins()
            .iconst(types::I8, i64::from(self.layout.real_tag));
        let int = self.b.ins().iconst(types::I32, 0);
        let args = [tag, int, x].map(BlockArg::Value);
        self.b.ins().jump(to, &args);
    }

    fn real_op(&mut self, op: BinOp, x: Value, y: Value) -> Value {
        match op {
            BinOp::Add => self.b.ins().fadd(x, y),
            BinOp::Sub => self.b.ins().fsub(x, y),
            _ => self.b.ins().fmul(x, y),
        }
    }

    /// `+`, `-` and `*`: integers while the result fits, else reals, the same
    /// as `ops::binary_numbers` gives them.
    fn arith(&mut self, op: BinOp, a: Val, b: Val) -> Val {
        let (ka, kb) = (self.known_int(a), self.known_int(b));
        if matches!(ka, Known::No) || matches!(kb, Known::No) {
            let (a, b) = (self.expect_number(a), self.expect_number(b));
            let (x, y) = (self.real(a), self.real(b));
            return Val::Real(self.real_op(op, x, y));
        }
        let (meet, v) = self.meeting();
        let both = match (ka, kb) {
            (Known::RunTime(x), Known::RunTime(y)) => Some(self.b.ins().band(x, y)),
            (Known::RunTime(x), _) | (_, Known::RunTime(x)) => Some(x),
            _ => None,
        };
        let ints = self.b.create_block();
        let reals = both.map(|both| {
            let reals = self.b.create_block();
            self.b.ins().brif(both, ints, &[], reals, &[]);
            reals
        });
        if reals.is_none() {
            self.b.ins().jump(ints, &[]);
        }
        self.b.switch_to_block(ints);
        let (x, y) = (self.int_payload(a), self.int_payload(b));
        let (n, overflow) = match op {
            BinOp::Add => self.b.ins().sadd_overflow(x, y),
            BinOp::Sub => self.b.ins().ssub_overflow(x, y),
            _ => self.b.ins().smul_overflow(x, y),
        };
        let wide = self.b.create_block();
        let tag = self
            .b
            .ins()
            .iconst(types::I8, i64::from(self.layout.int_tag));
        let zero = self.b.ins().f64const(0.0);
        let args = [tag, n, zero].map(BlockArg::Value);
        self.b.ins().brif(overflow, wide, &[], meet, &args);
        self.b.switch_to_block(wide);
        let (fx, fy) = (
            self.b.ins().fcvt_from_sint(types::F64, x),
            self.b.ins().fcvt_from_sint(types::F64, y),
        );
        let r = self.real_op(op, fx, fy);
        self.jump_real(meet, r);
        if let Some(reals) = reals {
            self.b.switch_to_block(reals);
            let (a, b) = (self.expect_number(a), self.expect_number(b));
            let (fx, fy) = (self.real(a), self.real(b));
            let r = self.real_op(op, fx, fy);
            self.jump_real(meet, r);
        }
        self.b.switch_to_block(meet);
        v
    }

    /// The `i32` reading of a value on a path where it is an integer.
    fn int_payload(&mut self, v: Val) -> Value {
        match v {
            Val::Int(x) => x,
            Val::Dyn { int, .. } => int,
            Val::Real(_) => self.b.ins().iconst(types::I32, 0),
        }
    }

    /// A comparison's truth, 0 or 1 as an `i8`.
    fn compare(&mut self, op: BinOp, a: Val, b: Val) -> Value {
        let (ka, kb) = (self.known_int(a), self.known_int(b));
        let cc = int_cc(op);
        let fcc = float_cc(op);
        match (ka, kb) {
            (Known::Yes, Known::Yes) => {
                let (x, y) = (self.int_payload(a), self.int_payload(b));
                return self.b.ins().icmp(cc, x, y);
            }
            (Known::No, _) | (_, Known::No) => {
                let (a, b) = (self.expect_number(a), self.expect_number(b));
                let (x, y) = (self.real(a), self.real(b));
                return self.b.ins().fcmp(fcc, x, y);
            }
            _ => {}
        }
        let both = match (ka, kb) {
            (Known::RunTime(x), Known::RunTime(y)) => self.b.ins().band(x, y),
            (Known::RunTime(x), _) | (_, Known::RunTime(x)) => x,
            _ => unreachable!("taken above"),
        };
        let meet = self.b.create_block();
        let truth = self.b.append_block_param(meet, types::I8);
        let (ints, reals) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(both, ints, &[], reals, &[]);
        self.b.switch_to_block(ints);
        let (x, y) = (self.int_payload(a), self.int_payload(b));
        let c = self.b.ins().icmp(cc, x, y);
        self.b.ins().jump(meet, &[BlockArg::Value(c)]);
        self.b.switch_to_block(reals);
        let (a, b) = (self.expect_number(a), self.expect_number(b));
        let (x, y) = (self.real(a), self.real(b));
        let c = self.b.ins().fcmp(fcc, x, y);
        self.b.ins().jump(meet, &[BlockArg::Value(c)]);
        self.b.switch_to_block(meet);
        truth
    }

    /// Whether a number is not zero, as an `i8`; a NaN is not zero.
    fn truth(&mut self, v: Val) -> Value {
        match self.expect_number(v) {
            Val::Int(x) => self.b.ins().icmp_imm_s(IntCC::NotEqual, x, 0),
            Val::Real(x) => {
                let zero = self.b.ins().f64const(0.0);
                self.b.ins().fcmp(FloatCC::NotEqual, x, zero)
            }
            Val::Dyn { tag, int, real, .. } => {
                let is = self.is_tag(tag, self.layout.int_tag);
                let i = self.b.ins().icmp_imm_s(IntCC::NotEqual, int, 0);
                let zero = self.b.ins().f64const(0.0);
                let r = self.b.ins().fcmp(FloatCC::NotEqual, real, zero);
                self.b.ins().select(is, i, r)
            }
        }
    }

    /// Whether a number is 0 or more, as an `i8`: for a real by `>=`, so
    /// that -0 is and a NaN is not.
    fn non_negative(&mut self, v: Val) -> Value {
        match self.expect_number(v) {
            Val::Int(x) => self
                .b
                .ins()
                .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, x, 0),
            Val::Real(x) => {
                let zero = self.b.ins().f64const(0.0);
                self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, x, zero)
            }
            Val::Dyn { tag, int, real, .. } => {
                let is = self.is_tag(tag, self.layout.int_tag);
                let i = self
                    .b
                    .ins()
                    .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, int, 0);
                let zero = self.b.ins().f64const(0.0);
                let r = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, real, zero);
                self.b.ins().select(is, i, r)
            }
        }
    }

    fn bool_int(&mut self, c: Value) -> Val {
        Val::Int(self.b.ins().uextend(types::I32, c))
    }

    fn binary(&mut self, op: BinOp, a: Val, b: Val) -> Val {
        use BinOp as B;
        match op {
            B::Add | B::Sub | B::Mul => self.arith(op, a, b),
            B::Div => {
                let (a, b) = (self.expect_number(a), self.expect_number(b));
                let (x, y) = (self.real(a), self.real(b));
                // Dividing by zero, or by -0, is an error for the
                // interpreter to raise.
                let zero = self.b.ins().f64const(0.0);
                let by_zero = self.b.ins().fcmp(FloatCC::Equal, y, zero);
                self.fail_if(by_zero);
                Val::Real(self.b.ins().fdiv(x, y))
            }
            B::IntDiv | B::Mod => {
                let (x, y) = (self.expect_int(a), self.expect_int(b));
                // Division by zero is an error, and division by -1 wraps, but
                // Cranelift's division traps: both are left to the interpreter.
                let zero = self.b.ins().icmp_imm_s(IntCC::Equal, y, 0);
                self.fail_if(zero);
                let minus = self
                    .b
                    .ins()
                    .icmp_imm_s(IntCC::Equal, y, i64::from(-1i32 as u32));
                self.fail_if(minus);
                Val::Int(match op {
                    B::IntDiv => self.b.ins().sdiv(x, y),
                    _ => self.b.ins().srem(x, y),
                })
            }
            B::And | B::Or | B::Xor | B::Shl | B::Shr | B::UShr => {
                let (x, y) = (self.expect_int(a), self.expect_int(b));
                Val::Int(match op {
                    B::And => self.b.ins().band(x, y),
                    B::Or => self.b.ins().bor(x, y),
                    B::Xor => self.b.ins().bxor(x, y),
                    // Cranelift's shifts take the count modulo 32, the same as
                    // the interpreter's shifts do.
                    B::Shl => self.b.ins().ishl(x, y),
                    B::Shr => self.b.ins().sshr(x, y),
                    _ => self.b.ins().ushr(x, y),
                })
            }
            _ => {
                let c = self.compare(op, a, b);
                self.bool_int(c)
            }
        }
    }

    fn unary(&mut self, op: UnOp, a: Val) -> Val {
        match op {
            UnOp::Neg => match self.expect_number(a) {
                Val::Int(x) => Val::Int(self.b.ins().ineg(x)),
                Val::Real(x) => Val::Real(self.b.ins().fneg(x)),
                Val::Dyn { tag, int, real, .. } => Val::Dyn {
                    tag,
                    int: self.b.ins().ineg(int),
                    real: self.b.ins().fneg(real),
                    numeric: true,
                },
            },
            UnOp::Not => {
                let x = self.expect_int(a);
                Val::Int(self.b.ins().bnot(x))
            }
            UnOp::LogicalNot => {
                let t = self.truth(a);
                let c = self.b.ins().icmp_imm_s(IntCC::Equal, t, 0);
                self.bool_int(c)
            }
            UnOp::Truthy => {
                let t = self.truth(a);
                self.bool_int(t)
            }
        }
    }

    fn write(&mut self, to: Dest, v: Val) -> Result<(), String> {
        let p = match to {
            Dest::Hidden(k) => {
                self.hidden.insert(k, v);
                return Ok(());
            }
            Dest::Stack(k) => return self.write_stack(k, v),
            Dest::Place(p) => p,
        };
        self.fail_if_heap(p)?;
        self.store(p, v)
    }

    /// Makes `v` stack value `k`, failing if it is not a number.
    fn write_stack(&mut self, k: u8, v: Val) -> Result<(), String> {
        let slot = self.slot(k)?;
        let l = *self.layout;
        let values = match self.expect_number(v) {
            Val::Int(x) => [
                self.b.ins().iconst(types::I8, i64::from(l.int_tag)),
                x,
                self.b.ins().f64const(0.0),
            ],
            Val::Real(x) => [
                self.b.ins().iconst(types::I8, i64::from(l.real_tag)),
                self.b.ins().iconst(types::I32, 0),
                x,
            ],
            Val::Dyn { tag, int, real, .. } => [tag, int, real],
        };
        for (var, value) in slot.into_iter().zip(values) {
            self.b.def_var(var, value);
        }
        Ok(())
    }

    /// Fails if `p` holds a string or an array, which needs dropping: that
    /// is for the interpreter.
    fn fail_if_heap(&mut self, p: Place) -> Result<(), String> {
        let (base, at) = self.place(p)?;
        let old = self.b.ins().load(types::I8, FLAGS, base, at);
        let heap = (self.b.ins()).icmp_imm_s(
            IntCC::UnsignedGreaterThanOrEqual,
            old,
            i64::from(self.layout.first_heap_tag),
        );
        self.fail_if(heap);
        Ok(())
    }

    /// Writes a number over a number or nothing.
    fn store(&mut self, p: Place, v: Val) -> Result<(), String> {
        let (base, at) = self.place(p)?;
        let l = *self.layout;
        let (int_at, real_at) = (at + l.int_offset as i32, at + l.real_offset as i32);
        let (tag, int, real) = match v {
            Val::Int(x) => (
                self.b.ins().iconst(types::I8, i64::from(l.int_tag)),
                Some(x),
                None,
            ),
            Val::Real(x) => (
                self.b.ins().iconst(types::I8, i64::from(l.real_tag)),
                None,
                Some(x),
            ),
            Val::Dyn { tag, int, real, .. } => (tag, Some(int), Some(real)),
        };
        self.b.ins().store(FLAGS, tag, base, at);
        if let Some(int) = int {
            self.b.ins().store(FLAGS, int, base, int_at);
        }
        if let Some(real) = real {
            self.b.ins().store(FLAGS, real, base, real_at);
        }
        Ok(())
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        match *step {
            Step::Binary { op, a, b, to } => {
                let (a, b) = (self.read(a)?, self.read(b)?);
                let v = self.binary(op, a, b);
                self.write(to, v)?;
            }
            Step::Unary { op, a, to } => {
                let a = self.read(a)?;
                let v = self.unary(op, a);
                self.write(to, v)?;
            }
            Step::Move { from, to } => {
                let v = self.read(from)?;
                let v = self.expect_number(v);
                self.write(to, v)?;
            }
            Step::Jump { cond, target, when } => {
                let c = match cond {
                    Cond::Compare { op, a, b } if op.compares() => {
                        let (a, b) = (self.read(a)?, self.read(b)?);
                        self.compare(op, a, b)
                    }
                    Cond::Compare { op, .. } => return Err(format!("{op:?} is no comparison")),
                    Cond::Truth(a) => {
                        let a = self.read(a)?;
                        self.truth(a)
                    }
                    Cond::Within { value, limit, step } => {
                        let (v, t, s) = (self.read(value)?, self.read(limit)?, self.read(step)?);
                        let up = self.non_negative(s);
                        let below = self.compare(BinOp::LessEq, v, t);
                        let above = self.compare(BinOp::GreaterEq, v, t);
                        self.b.ins().select(up, below, above)
                    }
                };
                let on = self.b.create_block();
                let (to, args) = self.target(target)?;
                match when {
                    true => self.b.ins().brif(c, to, &args, on, &[]),
                    false => self.b.ins().brif(c, on, &[], to, &args),
                };
                self.b.switch_to_block(on);
            }
            Step::Commit { to, charged } => {
                self.restart = Restart {
                    pc: to,
                    charged,
                    depth: self.depth,
                    soft: false,
                }
            }
            Step::Depth(depth) => {
                if usize::from(depth) > MOST_STACK {
                    return Err("stack too deep".into());
                }
                self.depth = depth;
            }
            Step::Call { helper, args, to } => self.call(helper, &args, to)?,
            Step::Load { array, index, to } => {
                let v = self.load_element(array, index)?;
                self.write(to, v)?;
            }
            Step::Store {
                array,
                index,
                value,
            } => self.store_element(array, index, value)?,
        }
        Ok(())
    }

    /// The pointer to the view of the array in `p`, given a slot the first
    /// time `p` is named.
    fn view(&mut self, p: Place) -> Result<Value, String> {
        let next = self.views.len() as u32;
        let slot = *self.views.entry(p).or_insert(next);
        if slot as usize >= MOST_VIEWS {
            return Err("too many arrays".into());
        }
        let offset = slot as i64 * size_of::<View>() as i64;
        Ok(self.b.ins().iadd_imm_s(self.views_at, offset))
    }

    /// An index as an unsigned 64-bit number, the same as `as u32 as u64`
    /// on the `i32` it truncates to; anything but an integer or a real in
    /// the range of [`Index`] fails.
    fn index(&mut self, op: Operand) -> Result<Value, String> {
        let v = self.read(op)?;
        let n = match self.expect_number(v) {
            Val::Int(x) => x,
            Val::Real(x) => {
                let fits = self.real_within(x, FloatCC::GreaterThan, INDEX_ABOVE, INDEX_BELOW);
                self.fail_unless(fits);
                self.b.ins().fcvt_to_sint_sat(types::I32, x)
            }
            Val::Dyn { tag, int, real, .. } => {
                let is = self.is_tag(tag, self.layout.int_tag);
                let fits = self.real_within(real, FloatCC::GreaterThan, INDEX_ABOVE, INDEX_BELOW);
                let ok = self.b.ins().bor(is, fits);
                self.fail_unless(ok);
                let cut = self.b.ins().fcvt_to_sint_sat(types::I32, real);
                self.b.ins().select(is, int, cut)
            }
        };
        Ok(self.b.ins().uextend(types::I64, n))
    }

    /// Whether `x` is above (or at, for `low_cc` `>=`) `low` and below (or
    /// at) `high`, by ordered comparisons, so that a NaN is not.
    fn real_within(&mut self, x: Value, low_cc: FloatCC, low: f64, high: f64) -> Value {
        let high_cc = match low_cc {
            FloatCC::GreaterThan => FloatCC::LessThan,
            _ => FloatCC::LessThanOrEqual,
        };
        let (lo, hi) = (self.b.ins().f64const(low), self.b.ins().f64const(high));
        let above = self.b.ins().fcmp(low_cc, x, lo);
        let below = self.b.ins().fcmp(high_cc, x, hi);
        self.b.ins().band(above, below)
    }

    /// The indexes of an element, and the view of its array: then a block
    /// `top` that the code jumps to, where the flat index is worked out,
    /// and a block `miss` where an index out of the view's range goes. The
    /// caller fills `top` from where this leaves it and then calls
    /// [`Gen::refill`] on `miss`.
    fn element_start(&mut self, array: Place, index: Index) -> Result<ElementAt, String> {
        let indexes = match index {
            Index::One(i) => (self.index(i)?, None),
            Index::Two(i, j) => (self.index(i)?, Some(self.index(j)?)),
        };
        let place = self.address(array)?;
        let view = self.view(array)?;
        let (top, miss) = (self.b.create_block(), self.b.create_block());
        self.b.ins().jump(top, &[]);
        self.b.switch_to_block(top);
        let flat = match indexes {
            (i, None) => i,
            (i, Some(j)) => {
                let rows = self.b.ins().load(types::I64, FLAGS, view, VIEW_ROWS);
                let cols = self.b.ins().load(types::I64, FLAGS, view, VIEW_COLS);
                let in_rows = self.b.ins().icmp(IntCC::UnsignedLessThan, i, rows);
                let in_cols = self.b.ins().icmp(IntCC::UnsignedLessThan, j, cols);
                let inside = self.b.ins().band(in_rows, in_cols);
                let on = self.b.create_block();
                self.b.ins().brif(inside, on, &[], miss, &[]);
                self.b.switch_to_block(on);
                let row = self.b.ins().imul(i, cols);
                self.b.ins().iadd(row, j)
            }
        };
        Ok(ElementAt {
            place,
            view,
            flat,
            top,
            miss,
        })
    }

    /// The address of element `flat` of `width` in `view`, the only
    /// address of an element that native code computes: in the generated
    /// code, `flat` is first compared with the view's length for that
    /// width, and goes to `no` unless it is below. Continues in a new block
    /// where it is.
    fn element(&mut self, view: Value, flat: Value, width: Width, no: Block) -> Value {
        let (len_at, shift) = match width {
            Width::Int => (VIEW_INTS, 2),
            Width::Real => (VIEW_REALS, 3),
        };
        let len = self.b.ins().load(types::I64, FLAGS, view, len_at);
        let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, flat, len);
        let on = self.b.create_block();
        self.b.ins().brif(inside, on, &[], no, &[]);
        self.b.switch_to_block(on);
        let data = self.b.ins().load(types::I64, FLAGS, view, VIEW_DATA);
        let offset = self.b.ins().ishl_imm_u(flat, shift);
        self.b.ins().iadd(data, offset)
    }

    /// The block `miss` of an element: fails if the view is filled, and
    /// otherwise marks it filled, calls the viewer and goes back to `top`.
    /// Marking it before the call means a viewer that misbehaves cannot
    /// make the code loop.
    fn refill(&mut self, at: &ElementAt) -> Result<(), String> {
        let viewer = self.viewer.ok_or("array elements without a viewer")?;
        self.b.switch_to_block(at.miss);
        let filled = self.b.ins().load(types::I64, FLAGS, at.view, VIEW_FILLED);
        let done = self.b.ins().icmp_imm_s(IntCC::NotEqual, filled, 0);
        self.fail_if(done);
        // Counted before the view is touched: a call that leaves the
        // count at 0 has left every view as it found it.
        let fills = self.b.ins().load(types::I32, FLAGS, self.ctx, CTX_FILLS);
        let fills = self.b.ins().iadd_imm_s(fills, 1);
        self.b.ins().store(FLAGS, fills, self.ctx, CTX_FILLS);
        let one = self.b.ins().iconst(types::I64, 1);
        self.b.ins().store(FLAGS, one, at.view, VIEW_FILLED);
        let ptr = types::I64;
        let mut sig = Signature::new(self.call_conv);
        sig.params.extend([AbiParam::new(ptr); 3]);
        sig.returns.push(AbiParam::new(types::I32));
        let sig = self.b.import_signature(sig);
        let address = i64::try_from(viewer).map_err(|e| e.to_string())?;
        let callee = self.b.ins().iconst(ptr, address);
        let args = [self.ctx, at.place, at.view];
        let call = self.b.ins().call_indirect(sig, callee, &args);
        let status = self.b.inst_results(call)[0];
        let failed = (self.b.ins()).icmp_imm_s(IntCC::NotEqual, status, i64::from(HELPER_OK));
        self.fail_if(failed);
        self.b.ins().jump(at.top, &[]);
        Ok(())
    }

    /// [`Step::Load`]'s element, as a number of the array's kind.
    fn load_element(&mut self, array: Place, index: Index) -> Result<Val, String> {
        let at = self.element_start(array, index)?;
        let (meet, v) = self.meeting();
        let reals = self.b.create_block();
        let l = *self.layout;
        let address = self.element(at.view, at.flat, Width::Int, reals);
        let n = self.b.ins().load(types::I32, FLAGS, address, 0);
        let tag = self.b.ins().iconst(types::I8, i64::from(l.int_tag));
        let zero = self.b.ins().f64const(0.0);
        self.b
            .ins()
            .jump(meet, &[tag, n, zero].map(BlockArg::Value));
        self.b.switch_to_block(reals);
        let address = self.element(at.view, at.flat, Width::Real, at.miss);
        let x = self.b.ins().load(types::F64, FLAGS, address, 0);
        self.jump_real(meet, x);
        self.refill(&at)?;
        self.b.switch_to_block(meet);
        Ok(v)
    }

    /// [`Step::Store`]'s write. Everything that can fail is checked before
    /// the element is written.
    fn store_element(&mut self, array: Place, index: Index, value: Operand) -> Result<(), String> {
        let v = self.read(value)?;
        let v = self.expect_number(v);
        let at = self.element_start(array, index)?;
        let (done, reals) = (self.b.create_block(), self.b.create_block());
        let address = self.element(at.view, at.flat, Width::Int, reals);
        let n = self.stored_int(v);
        self.b.ins().store(FLAGS, n, address, 0);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(reals);
        let address = self.element(at.view, at.flat, Width::Real, at.miss);
        let x = self.real(v);
        self.b.ins().store(FLAGS, x, address, 0);
        self.b.ins().jump(done, &[]);
        self.refill(&at)?;
        self.b.switch_to_block(done);
        Ok(())
    }

    /// A number as it goes into an array of `i32`s: an integer unchanged,
    /// a real from -2147483648 to 2147483647 truncated toward zero, and a
    /// failure for any other real. Only for a value checked by
    /// [`Gen::expect_number`].
    fn stored_int(&mut self, v: Val) -> Value {
        let within = FloatCC::GreaterThanOrEqual;
        match v {
            Val::Int(x) => x,
            Val::Real(x) => {
                let fits = self.real_within(x, within, STORED_LOWEST, STORED_HIGHEST);
                self.fail_unless(fits);
                self.b.ins().fcvt_to_sint_sat(types::I32, x)
            }
            Val::Dyn { tag, int, real, .. } => {
                let is = self.is_tag(tag, self.layout.int_tag);
                let fits = self.real_within(real, within, STORED_LOWEST, STORED_HIGHEST);
                let ok = self.b.ins().bor(is, fits);
                self.fail_unless(ok);
                let cut = self.b.ins().fcvt_to_sint_sat(types::I32, real);
                self.b.ins().select(is, int, cut)
            }
        }
    }

    /// A number's tag as an `i32` and its payload as an `i64`, the form of
    /// [`Arg::Number`]. Only for a value checked by [`Gen::expect_number`].
    fn number_words(&mut self, v: Val) -> (Value, Value) {
        let l = *self.layout;
        match v {
            Val::Int(x) => (
                self.b.ins().iconst(types::I32, i64::from(l.int_tag)),
                self.b.ins().sextend(types::I64, x),
            ),
            Val::Real(x) => (
                self.b.ins().iconst(types::I32, i64::from(l.real_tag)),
                self.b.ins().bitcast(types::I64, MemFlagsData::new(), x),
            ),
            Val::Dyn { tag, int, real, .. } => {
                let is = self.is_tag(tag, l.int_tag);
                let wide = self.b.ins().sextend(types::I64, int);
                let bits = self.b.ins().bitcast(types::I64, MemFlagsData::new(), real);
                let tag = self.b.ins().uextend(types::I32, tag);
                (tag, self.b.ins().select(is, wide, bits))
            }
        }
    }

    /// Calls a helper, fails unless it returns [`HELPER_OK`], and writes
    /// the number it gave back to `to`. Everything that can fail but the
    /// helper is checked before the call, so that a helper that does its
    /// work is the last thing to happen.
    fn call(
        &mut self,
        helper: usize,
        args: &[Option<Arg>],
        to: Option<Dest>,
    ) -> Result<(), String> {
        let ptr = types::I64;
        if let Some(Dest::Place(p)) = to {
            self.fail_if_heap(p)?;
        }
        let mut sig = Signature::new(self.call_conv);
        sig.params.push(AbiParam::new(ptr));
        let mut values = vec![self.ctx];
        for arg in args.iter().map_while(|a| *a) {
            match arg {
                Arg::Address(p) => {
                    values.push(self.address(p)?);
                    sig.params.push(AbiParam::new(ptr));
                }
                Arg::Number(op) => {
                    let v = self.read(op)?;
                    let v = self.expect_number(v);
                    let (tag, bits) = self.number_words(v);
                    values.extend([tag, bits]);
                    sig.params.push(AbiParam::new(types::I32));
                    sig.params.push(AbiParam::new(types::I64));
                }
            }
        }
        sig.returns.push(AbiParam::new(types::I32));
        let sig = self.b.import_signature(sig);
        let address = i64::try_from(helper).map_err(|e| e.to_string())?;
        let callee = self.b.ins().iconst(ptr, address);
        let call = self.b.ins().call_indirect(sig, callee, &values);
        let status = self.b.inst_results(call)[0];
        let failed = (self.b.ins()).icmp_imm_s(IntCC::NotEqual, status, i64::from(HELPER_OK));
        self.fail_if(failed);
        let Some(to) = to else {
            return Ok(());
        };
        // Only a number's tag is taken, checked in full: a place must never
        // get the tag of a string or an array. A helper that keeps its
        // contract never fails here.
        let l = *self.layout;
        let tag = self.b.ins().load(types::I32, FLAGS, self.ctx, CTX_OUT_TAG);
        let int = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, i64::from(l.int_tag));
        let real = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, i64::from(l.real_tag));
        let either = self.b.ins().bor(int, real);
        self.fail_unless(either);
        let bits = self.b.ins().load(types::I64, FLAGS, self.ctx, CTX_OUT_BITS);
        let v = Val::Dyn {
            tag: self.b.ins().ireduce(types::I8, tag),
            int: self.b.ins().ireduce(types::I32, bits),
            real: self.b.ins().bitcast(types::F64, MemFlagsData::new(), bits),
            numeric: true,
        };
        match to {
            Dest::Hidden(k) => {
                self.hidden.insert(k, v);
                Ok(())
            }
            Dest::Stack(k) => self.write_stack(k, v),
            Dest::Place(p) => self.store(p, v),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn for_next(
        &mut self,
        var: Place,
        step: Operand,
        step_slot: Place,
        to: Operand,
        to_slot: Place,
        exit: u32,
        cont: u32,
    ) -> Result<(), String> {
        let v = self.read(Operand::Place(var))?;
        let s0 = self.read(Operand::Place(step_slot))?;
        let (v, s0) = (self.expect_int(v), self.expect_int(s0));
        let (n, overflow) = self.b.ins().sadd_overflow(v, s0);
        self.fail_if(overflow);
        let int_operand = |g: &mut Self, op: Operand| -> Result<Value, String> {
            match op {
                Operand::Real(_) => Err("a real STEP or TO".into()),
                op => {
                    let v = g.read(op)?;
                    Ok(g.expect_int(v))
                }
            }
        };
        let s = int_operand(self, step)?;
        let t = int_operand(self, to)?;
        // `var` and `step_slot` hold integers, checked above; `to_slot`
        // may hold anything. Nothing is written until all is checked.
        self.fail_if_heap(to_slot)?;
        for (place, value) in [(var, n), (step_slot, s), (to_slot, t)] {
            self.store(place, Val::Int(value))?;
        }
        let up = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, s, 0);
        let below = self.b.ins().icmp(IntCC::SignedLessThanOrEqual, n, t);
        let above = self.b.ins().icmp(IntCC::SignedGreaterThanOrEqual, n, t);
        let more = self.b.ins().select(up, below, above);
        let (yes, yes_args) = self.target(cont)?;
        let (no, no_args) = self.target(exit)?;
        self.b.ins().brif(more, yes, &yes_args, no, &no_args);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::{EXIT, FAIL, MOST_ARGS};

    /// A value laid out the way a caller might: a tag, an `i32` at 4 and
    /// an `f64` at 8.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    struct Slot {
        tag: u8,
        int: i32,
        real: f64,
    }

    const LAYOUT: Layout = Layout {
        size: 16,
        int_tag: 1,
        real_tag: 2,
        first_heap_tag: 3,
        int_offset: 4,
        real_offset: 8,
    };

    fn int(n: i32) -> Slot {
        Slot {
            tag: 1,
            int: n,
            real: 0.0,
        }
    }

    fn real(x: f64) -> Slot {
        Slot {
            tag: 2,
            int: 0,
            real: x,
        }
    }

    fn at(index: u32) -> Place {
        Place { table: 0, index }
    }

    fn args(list: &[Arg]) -> [Option<Arg>; MOST_ARGS] {
        let mut all = [None; MOST_ARGS];
        for (to, arg) in all.iter_mut().zip(list) {
            *to = Some(*arg);
        }
        all
    }

    /// Runs one entry of `steps` (address 0, cost 4, then 100) on `table`
    /// with a budget of 10: the status, `pc` and the budget left.
    fn run(steps: Vec<Step>, table: &mut [Slot]) -> (u32, u64, u64) {
        run_viewed(steps, table, None)
    }

    /// [`run`] with the viewer at address `viewer`.
    fn run_viewed(steps: Vec<Step>, table: &mut [Slot], viewer: Option<usize>) -> (u32, u64, u64) {
        let region = Region {
            entries: vec![Entry {
                pc: 0,
                len: 4,
                depth: 0,
                declines: false,
                body: Body::Steps { steps, next: 100 },
            }],
            resumes: Vec::new(),
            viewer,
        };
        let code = compile(&region, &LAYOUT).expect("compiles");
        assert!(code.need()[0] <= table.len());
        let mut views = vec![View::EMPTY; code.views()];
        let tables = [table.as_mut_ptr().cast(), std::ptr::null_mut()];
        let mut ctx = Ctx::new(tables, 0, 10, views.as_mut_ptr());
        // SAFETY: test only: the table holds every place the code names,
        // laid out as LAYOUT says, the views are as many as the code uses
        // and empty, and the helpers below take what the calls pass.
        let status = unsafe { code.run(&mut ctx) };
        (status, ctx.pc, ctx.left)
    }

    /// Calls of [`counted`], which only one test makes.
    static CALLS: AtomicU32 = AtomicU32::new(0);

    /// The integer at `place` plus the number given, as a real.
    extern "C" fn add(ctx: *mut Ctx, place: *const Slot, tag: u32, bits: u64) -> u32 {
        // SAFETY: test only: native code passes its `Ctx` and a place of
        // the table, both valid for the call.
        let (ctx, place) = unsafe { (&mut *ctx, &*place) };
        let x = match tag {
            1 => f64::from(bits as i32),
            2 => f64::from_bits(bits),
            _ => return 7,
        };
        ctx.out = Number {
            tag: 2,
            bits: (f64::from(place.int) + x).to_bits(),
        };
        HELPER_OK
    }

    /// Gives back the number it is given, unchanged.
    extern "C" fn echo(ctx: *mut Ctx, tag: u32, bits: u64) -> u32 {
        // SAFETY: test only, as in `add`.
        unsafe { (*ctx).out = Number { tag, bits } };
        HELPER_OK
    }

    /// [`echo`], counted.
    extern "C" fn counted(ctx: *mut Ctx, tag: u32, bits: u64) -> u32 {
        CALLS.fetch_add(1, Ordering::Relaxed);
        echo(ctx, tag, bits)
    }

    /// Declines whatever it is given.
    extern "C" fn decline(_ctx: *mut Ctx) -> u32 {
        1
    }

    /// Gives back the tag of something that is not a number.
    extern "C" fn not_a_number(ctx: *mut Ctx) -> u32 {
        // SAFETY: test only, as in `add`.
        unsafe { (*ctx).out = Number { tag: 3, bits: 0 } };
        HELPER_OK
    }

    fn call(helper: usize, list: &[Arg], to: Option<Dest>) -> Step {
        Step::Call {
            helper,
            args: args(list),
            to,
        }
    }

    /// The fields of `Ctx` native code reads and writes are where
    /// `offset_of!` says, and the helper's arguments and result go through
    /// them: a place's address, a number of each kind from a place and
    /// carried in the step, and the result written to a place and to a
    /// hidden value.
    #[test]
    fn helpers_get_their_arguments_and_give_back_a_number() {
        if !SUPPORTED {
            return;
        }
        assert_eq!(CTX_PC as usize, 16);
        assert_eq!(CTX_LEFT as usize, 24);
        assert_eq!(CTX_OUT_TAG as usize, 32);
        assert_eq!(CTX_OUT_BITS as usize, 40);
        assert_eq!(CTX_VIEWS as usize, 48);
        assert_eq!(CTX_ENTRY as usize, 56);
        assert_eq!(CTX_DEPTH as usize, 60);
        assert_eq!(ctx_stack(0), (64, 72));
        assert_eq!(ctx_stack(15), (304, 312));
        assert_eq!(size_of::<Ctx>(), 328);
        let add = add as extern "C" fn(*mut Ctx, *const Slot, u32, u64) -> u32 as usize;
        let echo = echo as extern "C" fn(*mut Ctx, u32, u64) -> u32 as usize;
        for (b, want) in [
            (Operand::Place(at(1)), 7.5),
            (Operand::Int(-3), 2.0),
            (Operand::Real(0.25), 5.25),
        ] {
            let mut table = [int(5), real(2.5), int(0)];
            let steps = vec![call(
                add,
                &[Arg::Address(at(0)), Arg::Number(b)],
                Some(Dest::Place(at(2))),
            )];
            assert_eq!(run(steps, &mut table), (EXIT, 100, 6), "{b:?}");
            assert_eq!((table[2].tag, table[2].real), (2, want), "{b:?}");
        }
        // Through a hidden value, and every kind of number unchanged.
        for v in [
            int(i32::MIN),
            int(-1),
            real(-0.0),
            real(f64::NAN),
            real(1e300),
        ] {
            let mut table = [v, int(9)];
            let steps = vec![
                call(
                    echo,
                    &[Arg::Number(Operand::Place(at(0)))],
                    Some(Dest::Hidden(0)),
                ),
                Step::Move {
                    from: Operand::Hidden(0),
                    to: Dest::Place(at(1)),
                },
            ];
            assert_eq!(run(steps, &mut table), (EXIT, 100, 6), "{v:?}");
            let got = table[1];
            match v.tag {
                1 => assert_eq!((got.tag, got.int), (1, v.int)),
                _ => assert_eq!((got.tag, got.real.to_bits()), (2, v.real.to_bits())),
            }
        }
    }

    /// A region that works on the stack: `p0` pushed, `p0+p1` pushed, `p2`
    /// pushed by an entry that declines anything but a number, then `p2`
    /// stored to `p3` and the sum of the two below to `p4`.
    fn stack_region(resumes: Vec<u32>) -> Region {
        let place = |i| Operand::Place(at(i));
        let entry = |pc, depth, declines, steps| Entry {
            pc,
            len: 1,
            depth,
            declines,
            body: Body::Steps {
                steps,
                next: if pc == 3 { 100 } else { pc + 1 },
            },
        };
        let push = |from, k| Step::Move {
            from,
            to: Dest::Stack(k),
        };
        let add = |a, b, to| Step::Binary {
            op: BinOp::Add,
            a,
            b,
            to,
        };
        Region {
            entries: vec![
                entry(0, 0, false, vec![push(place(0), 0), Step::Depth(1)]),
                entry(
                    1,
                    1,
                    false,
                    vec![
                        add(Operand::Stack(0), place(1), Dest::Stack(1)),
                        Step::Depth(2),
                    ],
                ),
                entry(2, 2, true, vec![push(place(2), 2), Step::Depth(3)]),
                entry(
                    3,
                    3,
                    false,
                    vec![
                        Step::Depth(2),
                        Step::Move {
                            from: Operand::Stack(2),
                            to: Dest::Place(at(3)),
                        },
                        Step::Depth(0),
                        add(Operand::Stack(0), Operand::Stack(1), Dest::Place(at(4))),
                    ],
                ),
            ],
            resumes,
            viewer: None,
        }
    }

    /// Runs `code` on `table` from entry point `entry` with `stack` and a
    /// budget of `left`: the status and the `Ctx` it leaves.
    fn run_from(
        code: &Code,
        table: &mut [Slot],
        entry: u32,
        stack: &[Number],
        left: u64,
    ) -> (u32, Ctx) {
        assert!(code.need()[0] <= table.len());
        let tables = [table.as_mut_ptr().cast(), std::ptr::null_mut()];
        let mut ctx = Ctx::new(tables, 77, left, std::ptr::null_mut());
        ctx.entry = entry;
        ctx.depth = stack.len() as u32;
        ctx.stack[..stack.len()].copy_from_slice(stack);
        // SAFETY: test only: the table holds every place the code names,
        // laid out as LAYOUT says, the region has no views or helpers, and
        // the stack values given are numbers.
        let status = unsafe { code.run(&mut ctx) };
        (status, ctx)
    }

    fn number(v: Slot) -> Number {
        match v.tag {
            1 => Number {
                tag: 1,
                bits: v.int as i64 as u64,
            },
            _ => Number {
                tag: 2,
                bits: v.real.to_bits(),
            },
        }
    }

    /// Wherever the code returns, the `Ctx` holds the stack values of that
    /// point and their count: at the end, before an entry over the budget,
    /// before an entry that declines, and at a failure, which gives the
    /// stack from before the failing entry.
    #[test]
    fn stack_values_are_handed_over_at_every_way_out() {
        if !SUPPORTED {
            return;
        }
        let code = compile(&stack_region(Vec::new()), &LAYOUT).expect("compiles");
        let string = Slot {
            tag: 3,
            int: 0,
            real: 0.0,
        };
        for (a, b, sum) in [
            (int(5), int(-7), int(-2)),
            (int(i32::MAX), int(1), real(2147483648.0)),
            (real(0.5), int(2), real(2.5)),
            (real(-0.0), real(f64::INFINITY), real(f64::INFINITY)),
        ] {
            let table = || [a, b, real(9.25), int(0), int(0)];
            // To the end: nothing is left on the stack.
            let mut t = table();
            let (status, ctx) = run_from(&code, &mut t, 0, &[], 10);
            assert_eq!((status, ctx.pc, ctx.left, ctx.depth), (EXIT, 100, 6, 0));
            assert_eq!((t[3].tag, t[3].real), (2, 9.25));
            // `a + (a + b)`, as the fourth entry adds the two pushed.
            let twice = match (a.tag, sum.tag) {
                (1, 1) => (1, f64::from(a.int + sum.int)),
                (1, _) => (2, f64::from(a.int) + sum.real),
                _ => (2, a.real + sum.real),
            };
            let got = match t[4].tag {
                1 => (1, f64::from(t[4].int)),
                tag => (tag, t[4].real),
            };
            assert_eq!(got, twice, "{a:?} {b:?}");
            // The budget ends before each entry in turn.
            for left in 0..4 {
                let mut t = table();
                let (status, ctx) = run_from(&code, &mut t, 0, &[], left);
                assert_eq!((status, ctx.pc, ctx.left), (EXIT, left, 0));
                assert_eq!(u64::from(ctx.depth), left);
                let want = [number(a), number(sum), number(real(9.25))];
                assert_eq!(ctx.stack[..left as usize], want[..left as usize], "{left}");
            }
            // An entry that declines leaves before it, with nothing charged.
            let mut t = table();
            t[2] = string;
            let (status, ctx) = run_from(&code, &mut t, 0, &[], 10);
            assert_eq!((status, ctx.pc, ctx.left, ctx.depth), (EXIT, 2, 8, 2));
            assert_eq!(ctx.stack[..2], [number(a), number(sum)]);
            // A failure gives the stack from before its entry.
            let mut t = table();
            t[1] = string;
            let (status, ctx) = run_from(&code, &mut t, 0, &[], 10);
            assert_eq!((status, ctx.pc, ctx.left, ctx.depth), (FAIL, 1, 9, 1));
            assert_eq!(ctx.stack[0], number(a));
        }
    }

    /// The code starts at the entry point asked for, with the stack values
    /// it is given, and an entry point it does not have returns with the
    /// `Ctx` as it came.
    #[test]
    fn code_starts_at_its_entry_points_only() {
        if !SUPPORTED {
            return;
        }
        let code = compile(&stack_region(vec![3, 1]), &LAYOUT).expect("compiles");
        assert_eq!(code.point(0), Some((0, 0)));
        assert_eq!(code.point(3), Some((1, 3)));
        assert_eq!(code.point(1), Some((2, 1)));
        assert_eq!(code.point(2), None);
        let given = [int(4), real(1.5), real(-0.0)].map(number);
        let mut t = [int(0); 5];
        let (status, ctx) = run_from(&code, &mut t, 1, &given, 10);
        assert_eq!((status, ctx.pc, ctx.left, ctx.depth), (EXIT, 100, 9, 0));
        assert_eq!((t[3].tag, t[3].real.to_bits()), (2, (-0.0f64).to_bits()));
        assert_eq!((t[4].tag, t[4].real), (2, 5.5));
        // From the second entry, with the value the first would have pushed.
        let mut t = [int(0), int(3), real(8.0), int(0), int(0)];
        let (status, ctx) = run_from(&code, &mut t, 2, &given[..1], 10);
        assert_eq!((status, ctx.pc, ctx.left, ctx.depth), (EXIT, 100, 7, 0));
        assert_eq!((t[3].tag, t[3].real), (2, 8.0));
        assert_eq!((t[4].tag, t[4].int), (1, 11));
        for entry in [3, 4, 1000, u32::MAX] {
            let mut t = [int(1); 5];
            let (status, ctx) = run_from(&code, &mut t, entry, &given, 10);
            assert_eq!((status, ctx.pc, ctx.left, ctx.depth), (EXIT, 77, 10, 3));
            assert_eq!(ctx.stack[..3], given);
            assert!(t.iter().all(|v| (v.tag, v.int) == (1, 1)), "{entry}");
        }
    }

    /// A region is refused when it names a stack value past the cap, goes
    /// deeper than the cap, reaches an entry at a depth other than its own,
    /// or lists an entry point that is not one of its entries.
    #[test]
    fn stack_values_and_entry_points_are_bounded() {
        if !SUPPORTED {
            return;
        }
        let region = |depth, steps, resumes| Region {
            entries: vec![Entry {
                pc: 0,
                len: 1,
                depth,
                declines: false,
                body: Body::Steps { steps, next: 100 },
            }],
            resumes,
            viewer: None,
        };
        let push = |k| Step::Move {
            from: Operand::Int(1),
            to: Dest::Stack(k),
        };
        let pop = |k| Step::Move {
            from: Operand::Stack(k),
            to: Dest::Place(at(0)),
        };
        let top = MOST_STACK as u8;
        let ok = |r: &Region| compile(r, &LAYOUT).is_ok();
        assert!(ok(&region(top, vec![pop(top - 1)], vec![])));
        assert!(ok(&region(
            top - 1,
            vec![push(top - 1), Step::Depth(top)],
            vec![]
        )));
        assert!(!ok(&region(top + 1, vec![], vec![])));
        assert!(!ok(&region(top, vec![push(top)], vec![])));
        assert!(!ok(&region(top, vec![pop(top)], vec![])));
        assert!(!ok(&region(top, vec![Step::Depth(top + 1)], vec![])));
        assert!(!ok(&region(0, vec![], vec![5])));
        assert!(!ok(&region(0, vec![], vec![0])));
        // An entry that goes back to itself one deeper.
        let mut deeper = region(0, vec![push(0), Step::Depth(1)], vec![]);
        deeper.entries[0].body = Body::Steps {
            steps: vec![push(0), Step::Depth(1)],
            next: 0,
        };
        assert!(!ok(&deeper));
        // At the cap, all sixteen come back out.
        let full = region(top, vec![], vec![]);
        let code = compile(&full, &LAYOUT).expect("compiles");
        let given: Vec<Number> = (0..i32::from(top))
            .map(|n| number(int(n * 3 - 7)))
            .collect();
        let (status, ctx) = run_from(&code, &mut [int(0)], 0, &given, 10);
        assert_eq!((status, ctx.pc, ctx.depth), (EXIT, 100, u32::from(top)));
        assert_eq!(ctx.stack[..], given[..]);
    }

    /// A status other than OK, a result that is not a number, an argument
    /// that is not a number and a destination that holds a string each
    /// fail at the last commit, and nothing is written. The last two fail
    /// before the call.
    #[test]
    fn helpers_that_decline_or_misbehave_fail_the_region() {
        if !SUPPORTED {
            return;
        }
        let decline = decline as extern "C" fn(*mut Ctx) -> u32 as usize;
        let not_a_number = not_a_number as extern "C" fn(*mut Ctx) -> u32 as usize;
        let echo = counted as extern "C" fn(*mut Ctx, u32, u64) -> u32 as usize;
        let commit = Step::Commit { to: 2, charged: 1 };
        let heap = Slot {
            tag: 3,
            int: 0,
            real: 0.0,
        };
        let cases = [
            (call(decline, &[], None), [int(1), int(2)], true),
            (
                call(not_a_number, &[], Some(Dest::Place(at(1)))),
                [int(1), int(2)],
                true,
            ),
            (
                call(echo, &[Arg::Number(Operand::Place(at(0)))], None),
                [heap, int(2)],
                false,
            ),
            (
                call(
                    echo,
                    &[Arg::Number(Operand::Int(4))],
                    Some(Dest::Place(at(1))),
                ),
                [int(1), heap],
                false,
            ),
        ];
        for (step, table, called) in cases {
            let mut table = table;
            let before = CALLS.load(Ordering::Relaxed);
            let steps = vec![commit, step];
            assert_eq!(run(steps, &mut table), (FAIL, 2, 9), "{step:?}");
            assert_eq!(table[1].int, 2 * i32::from(table[1].tag == 1), "{step:?}");
            if !called {
                assert_eq!(CALLS.load(Ordering::Relaxed), before, "{step:?}");
            }
        }
    }

    thread_local! {
        /// The arrays the test viewer shows, and the viewer's calls.
        static INTS: std::cell::RefCell<Vec<i32>> = const { std::cell::RefCell::new(Vec::new()) };
        static REALS: std::cell::RefCell<Vec<f64>> = const { std::cell::RefCell::new(Vec::new()) };
        static VIEWED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// Shows [`INTS`] for a place holding the integer 1, [`REALS`] as 3
    /// rows for 2, and nothing for anything else.
    extern "C" fn viewer(_ctx: *mut Ctx, place: *const Slot, view: *mut View) -> u32 {
        VIEWED.with(|v| v.set(v.get() + 1));
        // SAFETY: test only: native code passes a place of the table and
        // a view of the call.
        let (place, view) = unsafe { (&*place, &mut *view) };
        match (place.tag, place.int) {
            (1, 1) => INTS.with(|a| {
                let mut a = a.borrow_mut();
                (view.data, view.ints) = (a.as_mut_ptr().cast(), a.len() as u64);
            }),
            (1, 2) => REALS.with(|a| {
                let mut a = a.borrow_mut();
                (view.data, view.reals) = (a.as_mut_ptr().cast(), a.len() as u64);
                (view.rows, view.cols) = (3, a.len() as u64 / 3);
            }),
            _ => {}
        }
        HELPER_OK
    }

    /// Does nothing to the view, and says it did its work.
    extern "C" fn lazy_viewer(_ctx: *mut Ctx, _place: *const Slot, _view: *mut View) -> u32 {
        VIEWED.with(|v| v.set(v.get() + 1));
        HELPER_OK
    }

    /// Elements are read and written through views: an integer and a real
    /// array, one and two indexes, an integer stored into reals, a real
    /// into integers truncated, every index past the end failing before
    /// anything is written, and each view filled once per call.
    #[test]
    fn elements_go_through_views() {
        if !SUPPORTED {
            return;
        }
        INTS.with(|a| *a.borrow_mut() = vec![10, 20, 30]);
        REALS.with(|a| *a.borrow_mut() = vec![0.5, 1.5, 2.5, 3.5, 4.5, 5.5]);
        let viewer = viewer as extern "C" fn(*mut Ctx, *const Slot, *mut View) -> u32 as usize;
        let place = |k: u32| Operand::Place(at(k));
        let one = |k: u32| Index::One(place(k));
        // Places: 0 the integer array, 1 the real array, 2 and 3 indexes,
        // 4 a value, 5 a result.
        let table = |i: Slot, j: Slot, v: Slot| [int(1), int(2), i, j, v, int(-7)];
        let steps = vec![
            Step::Load {
                array: at(0),
                index: one(2),
                to: Dest::Place(at(5)),
            },
            Step::Store {
                array: at(1),
                index: Index::Two(place(2), place(3)),
                value: place(4),
            },
            Step::Store {
                array: at(0),
                index: one(3),
                value: place(4),
            },
            Step::Load {
                array: at(0),
                index: one(3),
                to: Dest::Place(at(4)),
            },
        ];
        VIEWED.with(|v| v.set(0));
        let mut t = table(real(2.75), int(1), real(-1.5));
        assert_eq!(
            run_viewed(steps.clone(), &mut t, Some(viewer)),
            (EXIT, 100, 6)
        );
        assert_eq!((t[5].tag, t[5].int), (1, 30));
        assert_eq!((t[4].tag, t[4].int), (1, -1));
        assert_eq!(VIEWED.with(|v| v.get()), 2);
        assert_eq!(INTS.with(|a| a.borrow().clone()), [10, -1, 30]);
        assert_eq!(REALS.with(|a| a.borrow()[5]), -1.5);
        // An integer into the reals, at [0, 1].
        let mut t = table(int(0), int(1), int(4));
        assert_eq!(
            run_viewed(steps.clone(), &mut t, Some(viewer)),
            (EXIT, 100, 6)
        );
        assert_eq!(REALS.with(|a| a.borrow()[1]), 4.0);
        assert_eq!((t[5].tag, t[5].int), (1, 10));
        // Past the end of each, a negative index, a real out of range, and
        // a real too large for the integers: nothing is written.
        let store = vec![steps[2]];
        for (i, j, v, steps) in [
            (int(3), int(0), int(0), &steps),
            (int(0), int(2), int(0), &steps),
            (int(3), int(0), int(0), &steps),
            (int(-1), int(0), int(0), &steps),
            (int(1), int(-1), int(0), &steps),
            (real(2147483648.0), int(0), int(0), &steps),
            (real(f64::NAN), int(0), int(0), &steps),
            (int(1), int(0), real(2147483648.0), &store),
            (int(1), int(0), real(f64::NAN), &store),
        ] {
            let before = (
                INTS.with(|a| a.borrow().clone()),
                REALS.with(|a| a.borrow().clone()),
            );
            let mut t = table(i, j, v);
            let got = run_viewed(steps.clone(), &mut t, Some(viewer));
            assert_eq!(got, (FAIL, 0, 10), "{i:?} {j:?} {v:?}");
            let after = (
                INTS.with(|a| a.borrow().clone()),
                REALS.with(|a| a.borrow().clone()),
            );
            assert_eq!(before, after, "{i:?} {j:?} {v:?}");
        }
        // A viewer that leaves the view empty makes every access fail,
        // once: the view counts as filled.
        let lazy = lazy_viewer as extern "C" fn(*mut Ctx, *const Slot, *mut View) -> u32 as usize;
        VIEWED.with(|v| v.set(0));
        let mut t = table(int(0), int(0), int(0));
        assert_eq!(run_viewed(steps, &mut t, Some(lazy)), (FAIL, 0, 10));
        assert_eq!(VIEWED.with(|v| v.get()), 1);
    }

    /// A region with elements and no viewer does not compile, and neither
    /// does one with more arrays than [`MOST_VIEWS`].
    #[test]
    fn elements_need_a_viewer_and_few_arrays() {
        if !SUPPORTED {
            return;
        }
        let load = |k: u32| Step::Load {
            array: at(k),
            index: Index::One(Operand::Int(0)),
            to: Dest::Hidden(0),
        };
        let region = |steps: Vec<Step>, viewer| Region {
            entries: vec![Entry {
                pc: 0,
                len: 4,
                depth: 0,
                declines: false,
                body: Body::Steps { steps, next: 100 },
            }],
            resumes: Vec::new(),
            viewer,
        };
        assert!(compile(&region(vec![load(0)], None), &LAYOUT).is_err());
        let many = (0..=MOST_VIEWS as u32).map(load).collect();
        assert!(compile(&region(many, Some(1)), &LAYOUT).is_err());
        let most = (0..MOST_VIEWS as u32).map(load).collect();
        let code = compile(&region(most, Some(1)), &LAYOUT).expect("compiles");
        assert_eq!(code.views(), MOST_VIEWS);
    }
}
