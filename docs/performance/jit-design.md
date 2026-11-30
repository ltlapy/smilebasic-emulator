# JIT design

This document plans native code for the interpreter's hot loops. It covers
the choice of code generator, what gets compiled and from what, the
contract between native code and the VM, the memory safety argument,
determinism, the cost to the code base, and a staged plan. The numbers come
from a prototype (stage 1), behind the `jit` feature of `sb-core`, measured
under qemu and on an RK3326 handheld.

[benchmark-results.md](benchmark-results.md) has the interpreter's own
numbers, and [security.md](../development/security.md) the rules for `unsafe` code.

## Summary

**Go, with Cranelift, in stages, the feature off by default.** The
prototype compiles loops of integer and real arithmetic, comparisons and
integer FORs, and leaves everything else to the interpreter. On the
handheld, TPERF's VINT scene takes 1.80 ms of program time per frame instead
of 7.99 (4.4 times as fast) and 3.9 times as fast as the `unchecked-vars`
build; the covered loops run 2.2 to 3.7 times as fast, in step with
aarch64 instruction counts that fall by 48 to 72%. Scenes it does not
cover move by 5% or less, within the noise of code layout, and every
checksum is the same.

Three findings limit what it is worth in its current form:

- **Coverage.** GAME, VREAL, VARRAY and VDEF gain nothing: their loops read
  array elements, call builtins or DEFs, which the prototype does not
  compile. Array elements (stage 3) are what games loop over. Native
  code now reads and writes them itself, through a view of each array
  ([Array elements through views](#array-elements-through-views)), and
  calls pure builtins: VARRAY's x86-64 count per frame falls by 82% and
  VREAL's by 53% against the default build. GAME's program, without the
  drawing of the screen, runs 23.2% fewer aarch64 instructions than in
  the default build in its steady frames; the remaining fifth of its
  interpreted work is in loops of host commands (stage 5). Stage 3's 10%
  rule waits for the device.
- **Compile time.** Cranelift takes about 1 ms per entry on the Cortex-A35,
  6.4 ms for a loop of six. Compiling every loop at load cannot ship;
  compiling only hot loops (stage 2) must come first.
- **Size and trust.** 1.6 MB more in the aarch64 binary (1.8 MB with
  Cranelift 0.137), about twice the CPU time for a clean build, and
  generated code that no Rust check or Miri covers. The operator tests
  found a Cranelift miscompilation, fixed in 0.137.

The boundary with the VM is clean: a region is entered at one entry, returns
an address and the budget left, and fails back to `step` the same as a chain
does. The VM needed one `match` arm, two calls after `fuse::check`, and the
value layout fixed with `#[repr(u8)]`.

## Where the time goes now

After four passes over the fused code, on aarch64 a three-address chain
step costs 50 to 60 instructions, choosing an entry 16 to 19, reading a
variable 5 to 10 and a DEF call with its return about 300
([benchmark-results.md](benchmark-results.md#variables-and-constants-from-d081e7a)).
Of a step's instructions, the operator's own work is 2 to 5. The rest is
dispatch, tag tests that repeat for every operand, the bounds check and
address of each place, and spilling the loop's state around a large
`match`. A JIT removes the dispatch, keeps the loop state in registers,
folds constants and tag tests the code generator can see, and computes
every address at compile time.

## Backend

| | Cranelift | dynasm-rs or hand-written templates | Copy-and-patch |
|---|---|---|---|
| Architectures | x86-64, aarch64, riscv64, s390x | dynasm-rs: x86-64, x86, aarch64, riscv; templates: what we write | what the stencil compiler (LLVM) targets |
| arm32, 32-bit x86 | no | dynasm-rs: x86 yes, arm32 no | possible, more stencils |
| Binary size added (aarch64, `dist`, stripped `smilebasic-check`) | 1.57 MB (6.13 to 7.70 MB, measured) | under 100 KB (estimate) | stencils only, under 100 KB (estimate) |
| Build time added | a clean x86-64 `release` build of `smilebasic-check`: 105 to 224 s of CPU, 40 to 67 s wall (measured) | small | an LLVM step at build time, or checked-in stencils |
| Compile speed on a Cortex-A35 | 1.06 ms per entry, 6.4 ms for a loop of six entries (measured); x86-64 6.7 times as fast | tens of µs per region (estimate: one pass, no register allocation) | fastest: memcpy and patch |
| Code quality | register allocation, constant folding, GVN, instruction selection | what the templates give; values stay in memory between operations unless we write an allocator | stencils' quality, values pass through fixed registers or memory |
| Work per architecture | none: the IR is the same | all of it: templates, encodings, calling convention, tests | one stencil set per architecture, built by a tool we own |
| License | Apache-2.0 WITH LLVM-exception (Cranelift, regalloc2, target-lexicon), MIT/Apache (the rest) | dynasm-rs MPL-2.0 (file-level copyleft); templates ours | ours, but the build needs LLVM |
| Cross-build with `tools/build_handheld.py` | works unchanged (pure Rust; the `dist` cross-build of the prototype took 71 to 137 s after a change in `sb-core`, against 40 to 70 s without the feature) | works | needs clang for the target at build time |

The interpreter's semantics are in Rust (`ops::binary_numbers`). With
Cranelift, each operator is lowered once to an architecture-neutral IR, and
every target gets the same lowering. Templates and copy-and-patch repeat
that lowering per architecture, which doubles the places an operator's
rules live and the tests they need.

Cranelift's cost is size and compile speed. Both are measured below. The
compile speed problem has a known fix (compile only hot loops, stage 2); the
size is the price of the register allocator and instruction selector,
which the other two would need us to write.

**Recommendation: Cranelift**, pinned to the newest release that supports
the workspace's `rust-version`: 0.137, which sets it at Rust 1.97. The
prototype's numbers in this table and below are for 0.124 (Rust 1.87);
[Cranelift 0.137](#cranelift-0137) has what the move changed. arm32 and
32-bit x86 builds stay interpreted.

## What is compiled, and from what

The input is the fuser's output, [`Compiled::fast`](../../crates/sb-core/src/bytecode.rs)
and [`Compiled::micro`](../../crates/sb-core/src/fuse.rs), not the stack
bytecode or the AST. The fuser has already found statements, turned their
expressions into three-address steps with hidden places, and folded
constants into steps. Its entries also fix the boundaries where a time
slice can end. Native code that follows the same entries ends slices at
the same instructions, which the tests compare.

### Regions

A region is a loop: an entry that a later entry jumps back to (the head),
and the entries with native forms reachable from it up to the last entry
that jumps back, at most 64. Native code is one function per region. It
starts at the head, runs entries and jumps between them directly, and
returns when the next entry is outside the region, costs more than the
budget left, or cannot do its work. A region that does not come back to its
head is not compiled, because entering native code costs a call.

The VM keeps a copy of the program's entries with `FastOp::Native(n)` in
place of the head's entry, and runs that copy. `run_fused` stops before a
head the way it stops before a call; its caller enters region `n` and
continues from the `pc` it returns
([Entering native code outside the dispatch loop](#entering-native-code-outside-the-dispatch-loop)).
Every other address keeps its interpreter entry, so the interpreter can
continue from any address where native code stops.

### Entry kinds

The prototype compiles:

- `Chain` entries whose steps are operators, moves, jumps and commits: the
  integer and real forms of `+ - * /`, `DIV`, `MOD`, `AND OR XOR << >> >>>`,
  the six comparisons, unary `-`, `NOT`, `!`, truthiness, and the
  comparison and truth jumps;
- the stack-free entries of numbers: `Nop`, `Jump`, `Move`, `AddStore` and
  the related entries with or without a constant, `VarsStore`, the `Unless*`
  jumps, `VarsJump`, `VarsJumpTrue`;
- `ForNext` when its TO and STEP are separate from the counter (`apart`) and
  integers or integer constants;
- `ForCheck`, the test of a FOR whose TO or STEP is an expression
  (`FOR I=0 TO N-1`), on integers and reals;
- array elements of one or two indexes: the chain steps `Index1`, `Index2`,
  `StoreIndex1` and `StoreIndex2`, and the entry `Index1Store`, read and
  written through views (below);
- pure builtins in chains (`Micro::Builtin`, the functions
  `builtins::is_pure_call` names) of one to three arguments, as calls of
  helpers.

INC is fused as `+` on numbers since stage 3 (`Op::Append` in `fuse.rs`),
in all builds, so it runs natively too.

With the feature, the fuser weighs a chain's step at 5 instead of 6 tenths
of an entry, so that a statement of two operators becomes a chain rather
than two stack entries (`X#=X#+U#*T#`). Every form is the same program;
`tests/fused.rs` checks this for both weights.

Since stage 5 ([Regions that continue after calls](#regions-that-continue-after-calls))
the entries that work on numbers on the stack are compiled too: `Push`,
`Push2`, `Store`, `Swap`, `Reverse`, `JumpIfFalse`, `JumpIfTrue`,
`Unary`, `Truthy`, `Binary`, `Swapped`, `SwappedStore`, `Vars`, `Under`,
`UnderStore`, `Index1Vars`, `Index1Nested`, `StoreIndex1Vars`,
`StoreIndex1Nested`, the pure `Builtin`, and a chain's last pushes. A
loop of `&&` and `||` runs natively to its end. The entries that take
an array from the stack (`Index1`, `Index2`, `StoreIndex1`,
`StoreIndex2`), `Str`, `CallIdx`, `On` and elements of three or four
indexes stay with the interpreter, as do the calls, which native code
leaves for.

### Entering and leaving

```rust
#[repr(C)]
pub struct Ctx {
    pub tables: [*mut u8; 2], // globals and constants; the running DEF's variables
    pub pc: u64,              // out: where it stopped
    pub left: u64,            // in and out: the budget
    pub out: Number,          // a helper's result: a tag and payload bits
    pub views: *mut View,     // the views of the arrays the call uses
    pub entry: u32,           // in: the entry point to start at
    pub depth: u32,           // in and out: the stack values in `stack`
    pub stack: [Number; 16],  // the stack values, from the bottom
    pub fills: u32,           // out: the views native code filled
}
extern "C" fn(*mut Ctx) -> u32 // EXIT or FAIL
```

The function loads both table pointers and the budget once, keeps them in
registers, and stores `pc` and `left` back when it returns. A helper call
(`Step::Call`) passes the `Ctx` pointer first; the helper writes its
result to `out`.

### Values and guards

A variable may hold any kind of value regardless of its suffix
([sb4-pitfalls.md](../smilebasic4/sb4-pitfalls.md)), so every read tests the tag. The code
generator tracks, for each value it works with, whether it is known to be
an integer, known to be a real, or known only at run time (a variable
read, or the result of an operator on such a value). An operator on values
of known kinds is straight-line code; on a value known at run time, it
tests the tags and takes an integer or a real path, which meet again after
it. Constants, which fused steps carry, are known, and comparisons and bit
operators always give integers, so most tests fold away. A read loads the
tag and both payload readings; the tag decides which one is used.

A guard that fails ends the region with `FAIL` and the place to continue
from: the statement's start, or the last `Commit`'s target with the
instructions charged to it, the same as a failing chain step gives them now.
`run_fused` then stops the same way as for a failing chain, and `step` runs
the statement one instruction at a time, with the interpreter's own rules
and errors. Native code fails on:

- a value that is not a number where one is needed (a string, an array, an
  omitted value);
- `DIV` and `MOD` by 0 and by -1, and `/` by zero: the interpreter
  raises the error or computes the wrapped value;
- a real operand of `DIV`, `MOD`, `NOT` or a bit operator, which the
  interpreter truncates or checks;
- a write over a string or an array, which must be dropped;
- in `ForNext`, anything but integers, and a counter that overflows;
- an array element the view does not cover, or a value the element
  rules leave to the interpreter (below);
- a builtin that fails or gives anything but a number.

`ForCheck` fails only where `vm::for_continues` does: on a value that is
not a number. Integer, real and mixed counters, limits and steps, -0 and
NaN run natively.

An integer `+ - *` that overflows does not fail: it gives the real that
`ops::binary_numbers` gives, inline.

### One place for the rules

The operators' rules stay in `ops.rs`. Native code implements only the
cases that are a single machine operation on each type (`binary_numbers`'
fast paths), and fails on everything else. `crate::jit`'s tests run every
native operator, with the right side from a place and carried as a
constant, on 29 values (integers at the edges, ±0, NaN, infinities, reals
outside the 32-bit range, an omitted value, a string), and require the
same bits as `binary_numbers` or a failure where `binary_numbers` fails.
This test found a Cranelift 0.124 miscompilation: `-2147483648 DIV
-2147483648` with the divisor a constant gave -1. The mid-end took the
constant's bits, 2^31 unsigned, for a power of two and rewrote the `sdiv`
as a division by +2^31. Native code left that divisor to the interpreter
until 0.137, whose rule excludes the most negative number
(`opts/arithmetic.isle`). With 0.137 the operator tests pass for it in
both forms on x86-64 and on aarch64 under qemu, and native code divides
by it.

Every change to an operator's rules in `ops.rs` must also change its
lowering in `sb-jit`, or make it fail there. The operator tests fail until
both agree.

## The contract with the VM

### Memory layout

With the feature, `Value` is `#[repr(u8)]`. The language then fixes its
layout: a tag byte at offset 0 numbered by the variants' order (`Default`
0, `Int` 1, `Real` 2, `Str` 3, `Array` 4), and each variant's fields as a
`#[repr(C)]` struct after the tag would hold them, so an `i32` at 4 and an
`f64` at 8, in 16 bytes on 64-bit targets. `crate::jit::layout` derives the
offsets from mirror structs with `offset_of!`, and a test checks the tags
and payloads of real values. Reordering `Value`'s variants breaks that
test.

The tables are the slices `run_fused`'s `Vars` view holds: the globals'
table (globals, then the chains' eight hidden places, then constants) and
the running DEF's variables. Native code names places by table and index,
the same as `fuse::Var` does, and turns them into constant offsets at
compile time. The hidden places are kept in registers: they live only
within an entry.

### Budget, `pc` and `executed`

Each entry block starts with the interpreter's test, `len > left`, and
leaves before the entry if `len` is more than `left`; otherwise it subtracts
`len`. A failure returns the budget from before the entry, minus what the
chain charged before its last `Commit`. `run_fused` writes `pc` and
`executed` from what native code returns, the same as from its own loop, so
errors and resumption see the same values. `tests/fused.rs` runs its
programs in slices of 1, 2, 3, 5, 7, 13, 100 and 1,000,000 instructions, and
`tests/fuse_random.rs` its random programs in slices of 1, 2, 5, 13 and
1,000,000, fused (with native code, in a `jit` build) and unfused, and both
compare where each slice ends, how it ends and what is printed.

### What turns it off

`run_code` runs fused code only when no debugger step, TRACE, watch,
breakpoint, pending ON BREAK or work report (the speed model) is active.
Native code is entered between two runs of `run_fused`, by its caller, so
the same tests turn it off.
`SB_JIT=0` in `smilebasic-check` (and `sb_core::jit::set_enabled`) makes no
native code for programs loaded after it, to compare the same binary with
and without it.

### Calls

The prototype ends a region at any call. The full version:

- **DEF calls and returns within the slot**: the region calls the callee's
  region, or returns to `run_fused`, which makes the call the way it does
  now and enters the callee's native code at its first loop. `run_fused`
  handles the frame either way.
- **GOSUB and RETURN**: as now, in `run_fused`.
- **Pure builtins** (`ABS`, `SQR`, `SIN`, `MIN` and the others
  `builtins::is_pure_call` names): native code calls `extern "C"`
  wrappers through `Step::Call`, which run the same Rust function `step`
  runs and report failure as a status (done for chains, stage 3).
  Calling the same Rust functions keeps their results the same to the
  bit; Cranelift's own `sqrt` would match, but no other function of the
  C library or `libm` is required to.
- **Host commands and the other builtins**: native code returns to
  `run_fast`, which calls `host_call` and `builtin_call` as now, and
  continues at a resume point after the call
  ([Regions that continue after calls](#regions-that-continue-after-calls)).

### Panics and unwinding

Native code calls only helpers (`jit::helpers`), which are `extern "C"`
functions: those abort on an escaping panic since Rust 1.81. To keep
`Internal Error` rather than an abort, each helper wraps its body in
`catch_unwind`, keeps the panic for its thread and returns a status that
makes the region fail. `helpers::run`, the only way `Native::enter` runs
code, raises the panic again once native code has returned, so it unwinds
through `run_fused` and reaches the runtime the same as one raised by the
interpreter. A test runs a helper that panics, and one whose array is
borrowed elsewhere.

## Memory safety

Native code is outside Rust's checks and outside Miri. Its memory accesses
are bounded by construction: every address of a place is a table pointer
from `Ctx` plus a constant offset that `sb-jit`'s one address function
emits, and that function records the highest index per table (`need`).
Every address of an array element comes from a second function, which
compares the index with the length in the view first, in the generated
code. Besides those, native code touches only `Ctx` and the views, at
constant offsets.

| Invariant | Established by |
|---|---|
| `Value`'s layout matches `Layout` | `#[repr(u8)]`; `layout()` from `offset_of!`; a test per target |
| Every place native code touches is below `need` | `sb-jit`'s `place()`, the only address computation |
| The tables are at least `need` long | `Native::enter` compares `need` with the `Vars` view's lengths before each call |
| Nothing else uses the tables during the call | `Vars::native_tables` takes `&mut self` of the view that holds the borrows; the helpers only read the place they are given, through `&`, while native code waits for them |
| Native code writes only valid numbers, and never over a string or array | tags written are the integer or real tag; the write guard fails on tags from 3; a helper's result is stored only after its tag in `Ctx::out` is compared in full with those two |
| A helper's place argument points to a value in the tables | `Arg::Address` goes through `sb-jit`'s `place()`, so it counts in `need`, which `Native::enter` checks |
| Each helper call passes the arguments its helper takes | `jit.rs` names only the helpers of `jit::helpers`, and builds each call's arguments with the helper's own function (`pure_call`, and the viewer's call in `sb-jit`); the element and builtin tests run every helper through native code |
| An element access stays within its array | `sb-jit`'s `element()`, the only address computation for elements, compares the flat index with the view's length for the width it uses (`ints` for 4 bytes, `reals` for 8) and branches away unless it is below; two indexes are also compared with `rows` and `cols`. Tests: the element tests on 13 bases, arrays of one element among them, over 29 values as indexes; `sb-jit`'s `elements_go_through_views` |
| A view describes memory that is valid for the whole call | `helpers::describe` takes the pointer and the length from the same `Vec` of an integer or real array, and gives the empty view to anything else. Within a call no array can be resized, replaced or dropped: no entry with a native form calls anything that changes an array (PUSH, POP, RESIZE, FILL, SORT, COPY, ARYOP, LOADV and the other commands are calls, which end a region), a write over a place that holds a string or an array fails, a move takes only numbers, a helper's result is stored only as a number, and the helpers native code calls (the viewer, the pure builtins) change no array. So a place names the same array, or no array, for the whole call. Tests: `views_last_one_call` (PUSH, a base that changes kind, length or to a number, a DEF's local array, all between calls), `writes_over_arrays_drop_them` |
| Views are as many as the code uses, and empty or just filled when a call starts | `Native::enter` gets them from `empty_views`, which refuses a buffer shorter than `Code::views` or borrowed already and sets every view to `View::EMPTY` unless none may have been filled since they last were: native code adds to `Ctx::fills` before it touches a view, and `enter` marks the views used after a call that counted a fill, failed, or had one filled before it. `enter` then fills the views its record names, each from `helpers::describe` of the place `Code::view_places` gives for it, read through `Vars` before the tables' pointers are taken; `sb-jit` refuses a region of more than 64 arrays. Tests: `views_are_checked_and_emptied_before_each_call`, `elements_need_a_viewer_and_few_arrays`, `views_last_one_call`, the loops with calls of `tests/fused.rs` |
| A view is filled at most once per call | native code marks it filled before it calls the viewer and fails on a later miss, whatever the viewer did. Test: `elements_go_through_views` with a viewer that fills nothing |
| An array borrowed elsewhere is not written behind its borrow | `describe` takes `try_borrow_mut` and gives the empty view when that fails; the interpreter then meets the borrow. Tests: `an_element_of_a_borrowed_array_is_left_to_the_interpreter`, `views_describe_integer_and_real_arrays_only` |
| Two names of one array see each other's stores | element loads and stores carry neither `readonly` nor `can_move`, and nothing keeps an element in a register across a store. Tests: `a_store_through_one_name_shows_through_the_other`, the last loop of `views_last_one_call` |
| A value's unused bytes may be read and copied | native code loads both payload readings of a place and stores both; the tag says which counts, and Rust never reads the other |
| The entry a head runs interpreted is one `fuse::check` bounded for this program | `attach` copies it from the program `check` just passed; `Native::enter` gives it out only at the head's own address |
| Native code that makes no progress is not entered again | `Native::enter` runs the head's own entry when the address and budget come back unchanged |
| A region uses up the budget | an entry of length 0 has no native form |
| A program's native code is bounded | 1024 heads, 256 regions and 1 MiB of code per program, 64 entries per region; a loop is compiled once |
| `Ctx` is laid out as native code reads it | `#[repr(C)]`; the offsets come from `offset_of!` |
| Code is mapped while it runs | `Code::run` borrows the `Code`, which the program's `Rc` owns |
| No unwinding through native frames | helpers are `extern "C"` and run their bodies in `catch_unwind`; a panic is kept and `helpers::run` raises it again after native code returns |
| Helper addresses are valid when the code runs | they are constants of functions in the binary, put in the code when it is compiled; the code has no relocations |
| Native code matches the calling convention | Cranelift's `CallConv::triple_default`, Rust's `extern "C"` |

`fuse::check` still bounds the interpreter's own reads; a program with
`FastOp::Native` entries when the VM takes it (one cloned from another VM)
runs without fused code, because `check` refuses them.

Checks that stay in native code, in aarch64 instructions: a tag test is a
compare and a branch (2), a write's string test a load, compare and branch
(3), the budget test of an entry a compare, branch and subtract (3), an
overflow test one branch. There is no bounds check per access: `need` is
compared once per call. Keeping one on each access (a compare with a length
in a register, and a branch) would add 2 instructions to each of the 14
reads and writes in an iteration of VINT's loop (6 for the NEXT, 8 for the
two statements). That is 28 instructions, a quarter of the 120 that the
iteration runs natively on aarch64. Array elements keep theirs: a load
of the length from the view, a compare and a branch per access, and two
more of each for two indexes.

### W^X

| OS | How |
|---|---|
| Linux (prototype) | `mmap` read-write, copy, `mprotect` read-execute; on aarch64, `dc cvau`/`ic ivau` by `CTR_EL0`'s line sizes, then `isb` |
| Windows | `VirtualAlloc` read-write, `VirtualProtect` to `PAGE_EXECUTE_READ`, `FlushInstructionCache` |
| macOS on Apple Silicon | `mmap` with `MAP_JIT`, `pthread_jit_write_protect_np(0)` to write and `(1)` after, `sys_icache_invalidate`; signed builds need the `com.apple.security.cs.allow-jit` entitlement |
| macOS on Intel | the same as Linux |
| Systems that refuse executable memory (SELinux `execmem` denied, iOS, consoles) | `mmap` or `mprotect` fails, the region is not compiled, the program runs interpreted |

Pages are never writable and executable at the same time. The handheld's
kernel, 4.4, does not restrict mapping memory a process wrote as executable.

### Code lifetime

A program the VM holds is behind an `Rc` and never changes. Its native code
lives in `Compiled::native` and is dropped with the program: the program of
a slot, of EXEC, or of a line typed in DIRECT mode. The prototype maps a
page per region and frees it when the program is dropped; the full version
puts a program's regions in one arena. Code is never patched after it is
made.

### Tests

- Differential runs three ways: unfused, fused without native code, fused
  with it, at every slice budget. The prototype's default build compares
  fused against unfused on `tests/fused.rs`'s programs and the 1,500
  random programs of `tests/fuse_random.rs`; its `jit` build compares
  native against unfused on both, and the loops of `NATIVE_LOOPS` all three
  ways, and asserts that native code ran. Stage 2 runs every set all three
  ways.
- The operator tests above, on every target the JIT builds for.
- aarch64 in the test suite: `tools/build_handheld.py --jit --test` runs
  the tests under qemu-user, which runs generated code (and gives the same
  TPERF checksums).
- Fuzzing (stage 2): programs from the random generator and from a grammar
  fuzzer, run with and without native code, comparing output, errors and
  slice ends.
- AddressSanitizer on the Rust side (nightly `-Zsanitizer=address`). It
  checks the helpers and the glue; generated code is not instrumented,
  so a stray native access shows only where it breaks what Rust code
  reads later.
- Under Miri, `attach` makes no native code (`cfg(miri)`), so Miri can
  check the glue with the feature on, but not the native code; Miri has
  not been run with the feature on yet.

Two things stay unprovable: that Cranelift compiles our IR correctly (once
it did not; see above), and that the lowering is right for values the tests
do not try. A code generator bug means wrong results in a program, which the
user sees as SmileBASIC 4 behaving differently. If the bug reaches an
address, it means memory corruption that an untrusted program can cause. The
design leaves only the address function and `need` able to cause memory
corruption: a wrong operator or a wrong index within `need` gives wrong
values, not unsafety.
Like `unchecked-vars`, the feature is for builds whose users accept that.

## Determinism

- **Floating point.** Cranelift emits IEEE double operations, one
  instruction each (SSE2 on x86-64, scalar FP on aarch64), the same as rustc
  does for the interpreter. It never fuses a multiply and an add. Integer to
  real is `fcvt_from_sint`, exact, like `f64::from(i32)`. Comparisons use
  ordered conditions and `!=` the unordered one, the same as Rust's
  operators. NaN bits come from the same hardware instructions as in the
  interpreter on the same machine; Cranelift's NaN canonicalization is off.
- **Integers.** Overflow is tested with Cranelift's `sadd_overflow` and the
  related instructions; shifts take the count modulo 32, like
  `wrapping_shl`; `DIV` and `MOD` run natively only where they cannot trap.
- **The ISA.** The code generator targets each architecture's baseline,
  not the host's extensions, so every machine of an architecture runs the
  same instructions.

TPERF's checksums at 400 and 3600 frames are the same with the feature on
x86-64 and on aarch64 under qemu, and every device run's checksums match
those of the default build.

## Costs to the code base

- **A crate and a feature.** `crates/sb-jit` (Cranelift, executable memory,
  cache maintenance; it has no knowledge of SmileBASIC) and
  `crates/sb-core/src/jit.rs` (which loops, the lowering of entries and
  steps, the call, the operator tests) with `jit/helpers.rs` (the
  functions native code calls: the viewer of arrays and the pure
  builtins). The `jit` feature of `sb-core` is
  forwarded by `sb-runtime`, `sb-check` and `sb-sdl`, like `unchecked-vars`,
  and `tools/build_handheld.py --jit` builds and tests it.
- **Changes elsewhere, all behind `cfg(feature = "jit")`:** `Value` gets
  `#[repr(u8)]` (`value.rs`); `Compiled` a `native` field
  (`bytecode.rs`); `FastOp` a `Native` variant, `check` a refusal of it and
  the chain weighting a lower step cost (`fuse.rs`, which also makes
  `TEMPS` visible to the crate); `Vars` a `native_tables` method
  (`vars.rs`); `vm.rs` two calls of `jit::attach` after `fuse::check` and
  one arm of `run_fused`'s match, and `for_continues` and the four element
  functions visible to the crate. A default build compiles the same code
  as before, with no new `unsafe` and no new dependency in its binary.
  The one change to every build is INC fused as `+` (stage 3), which cuts
  a default build's instructions for `INC C` by 64%.
- **What every later change must also touch.** An operator's rules in
  `ops.rs`: its lowering in `sb-jit`, or a failure there; the operator
  tests catch a mismatch. A new `FastOp` kind: nothing, because `jit::lower`
  leaves kinds it does not know to the interpreter; a new `Micro` kind: an
  arm in `jit::lower_micro`, whose match has no wildcard. A
  change to how `run_fused` charges the budget or where it stops: the same
  in `sb-jit`'s entry blocks. `Value`'s variants: their order, which the
  layout test checks. A change to the element rules in `vm.rs`
  (`element1`, `element2`, `set_element1`, `set_element2`): the same in
  `sb-jit`'s `index`, `stored_int` and element steps, or a failure there;
  the element tests catch a mismatch. A change to a pure builtin needs
  nothing: the helpers call it.
- **Build time and size.** Cranelift 0.137 adds about 150 s of CPU to a
  clean build (x86-64 `release`: 106 s without it, 248 to 260 s with it;
  0.124 added about 115 s), 1.8 MB to an aarch64 `smilebasic-check`
  (6.13 to 7.95 MB, `dist`, stripped; 0.124 added 1.6) and 4.8 MB to an
  x86-64 one (7.29 to 12.13 MB, `release`, stripped; 0.124 added 4.3).
- **CI.** Clippy and the tests with `--features jit` on x86-64 (and
  aarch64 hosts), `tools/build_handheld.py --jit --test` under qemu for
  aarch64, the operator tests on both, and later the fuzzer.

## The prototype's numbers

The prototype is in `crates/sb-jit` and `crates/sb-core/src/jit.rs`, on
`main` at `9c1b55a`. It runs on Linux on x86-64 and aarch64.

### Method

The method is that of
[benchmark-results.md](benchmark-results.md#variables-and-constants-from-d081e7a):
x86-64 counts with `perf stat -e instructions:u` on the `release` build,
aarch64 with qemu's Cortex-A35 model on the `dist` build cross-built by
`tools/build_handheld.py`, from whole blocks under `setarch -R`. A loop's
count is the difference between programs that run it 3200 and 6400 times,
in a DEF with its own locals. A scene's count comes from TPERF, running the
scene alone with `#ONLY`, over frames 3 to 83 (x86-64) and 3 to 6
(aarch64), and covers the program and the CPU drawing.
Four builds: the default, `unchecked-vars` (the interpreter's best),
`jit`, and the `jit` binary with `SB_JIT=0` (no native code: what the
feature costs where it does not apply). qemu runs the generated code:
TPERF's checksums at 400 and 3600 frames are `e8e5f6dc467db861` and
`a6e1ed07824b1ad8` with the feature, on x86-64 and on aarch64 under qemu,
the same as without it.

The device is the RK3326 handheld of the earlier sets, front end stopped,
benchmark pinned to core 3, `--bench --fixed 80 --log`, the median of
`run_us` over frames 10 to 69, best of three runs, the four builds
alternating in rotated order. The loops ran 3000 times per frame with a
`VSYNC` after, in a program that clears the console, so that every build's
checksum is the same; it was.

### Loops

The covered loops are VINT's (`A%=(A%+I*3) AND 1023`, `B%=B% XOR (A%<<1)`),
the counters (`C=C+1:IF C>=60 THEN C=0:T=T+1`, `IF S<100 THEN S=S+2 ELSE
S=S-100`, `L=L+(I AND 3)`), the IF chain (`K=I MOD 5` and an `IF`/`ELSEIF`
chain on it) and the scalar reals (`X#=X#+U#*T#:Y#=Y#+W#*T#`, `IF X#>100
THEN X#=X#-100`, `W#=W#+0.01`). The others are controls the prototype
does not compile: a GOSUB, a function DEF call, VREAL's loop (`SQR`,
`SIN`) and VARRAY's (array elements).

Instructions per iteration of the loop:

| Loop | aarch64 default | aarch64 unchecked | aarch64 jit | aarch64 jit off | x86-64 default | x86-64 unchecked | x86-64 jit | x86-64 jit off |
|---|---|---|---|---|---|---|---|---|
| Empty FOR | 130.8 | 118.9 | 43.9 | 134.1 | 156.6 | 135.9 | 39.6 | 160.1 |
| VINT's | 429.0 | 374.8 | 119.6 | 443.7 | 478.2 | 369.7 | 97.8 | 492.3 |
| Counters | 466.3 | 428.5 | 204.9 | 478.3 | 542.5 | 459.4 | 178.8 | 557.8 |
| IF chain | 388.1 | 355.6 | 156.3 | 395.7 | 449.4 | 395.9 | 137.1 | 456.5 |
| Scalar reals | 536.9 | 492.3 | 280.5 | 540.4 | 618.9 | 564.8 | 237.8 | 615.4 |
| GOSUB | 261.8 | 259.2 | 265.0 | 264.9 | 303.1 | 281.0 | 309.1 | 309.4 |
| Function DEF | 623.6 | 626.9 | 653.6 | 653.8 | 728.9 | 711.0 | 764.2 | 763.9 |
| VREAL's | 720.8 | 634.3 | 730.7 | 730.3 | 763.9 | 625.9 | 781.1 | 780.8 |
| VARRAY's | 1143.9 | 973.0 | 1163.5 | 1163.0 | 1229.0 | 922.3 | 1265.4 | 1267.1 |

With native code off, the jit build runs 2 to 4% more instructions than
the default on the loops that native code would cover (VINT's 443.7 on
aarch64, 492.3 on x86-64), and the same as with it on the others.

Device, ms of program time per frame:

| Loop | Default | Unchecked | Jit | Jit off | Jit against default | Jit against unchecked |
|---|---|---|---|---|---|---|
| VINT's | 1.42 | 1.23 | 0.38 | 1.39 | -73.0% | -68.9% |
| Counters | 1.51 | 1.34 | 0.57 | 1.59 | -62.3% | -57.5% |
| IF chain | 1.27 | 1.14 | 0.47 | 1.28 | -62.7% | -58.4% |
| Scalar reals | 1.69 | 1.46 | 0.75 | 1.78 | -55.5% | -48.3% |
| Function DEF | 1.91 | 1.79 | 2.03 | 2.02 | +6.0% | +13.1% |
| VARRAY's | 3.85 | 3.19 | 3.77 | 3.76 | -2.1% | +18.1% |

The covered loops run 2.2 to 3.7 times as fast as the default build and 1.9
to 3.2 times as fast as `unchecked-vars`, on the device as in the counts.
The empty FOR, 44 aarch64 instructions natively, shows what is left:
the loop reads its counter and its STEP slot from memory each iteration,
tests their tags, and writes the counter and both slots back.

### Scenes

Instructions per frame, in millions:

| Scene | aarch64 default | aarch64 unchecked | aarch64 jit | aarch64 jit off | x86-64 default | x86-64 unchecked | x86-64 jit | x86-64 jit off |
|---|---|---|---|---|---|---|---|---|
| VINT | 8.14 | 7.17 | 2.58 | 8.40 | 8.74 | 6.81 | 2.02 | 9.01 |
| VREAL | 6.87 | 6.12 | 6.95 | 6.96 | 7.00 | 5.76 | 7.16 | 7.16 |
| VSTR | 12.82 | 13.03 | 12.96 | 12.93 | 11.53 | 11.60 | 11.81 | 11.81 |
| VARRAY | 11.85 | 10.14 | 12.04 | 12.04 | 12.44 | 9.37 | 12.82 | 12.82 |
| VDEF | 5.36 | 5.36 | 5.59 | 5.58 | 5.85 | 5.79 | 6.17 | 6.17 |
| GAME | 19.94 | 19.42 | 19.97 | 19.97 | 28.22 | 27.45 | 28.36 | 28.36 |

Device, ms of program time per frame:

| Scene | Default | Unchecked | Jit | Jit off | Jit against default | Jit against unchecked |
|---|---|---|---|---|---|---|
| VINT | 7.99 | 7.07 | 1.80 | 7.88 | -77.5% | -74.6% |
| VREAL | 7.05 | 6.10 | 7.41 | 7.43 | +5.2% | +21.5% |
| VSTR | 15.62 | 14.94 | 15.34 | 15.25 | -1.8% | +2.7% |
| VARRAY | 12.72 | 10.45 | 12.39 | 12.23 | -2.6% | +18.6% |
| VDEF | 5.33 | 5.04 | 5.59 | 5.58 | +4.8% | +10.8% |
| SPMOVE | 9.06 | 8.63 | 9.49 | 9.49 | +4.7% | +10.0% |
| GAME | 8.47 | 7.95 | 8.52 | 8.53 | +0.5% | +7.2% |

VINT, the one scene the prototype covers, takes 1.80 ms instead of 7.99,
4.4 times as fast, and 3.9 times as fast as `unchecked-vars`. Its
program runs 3.6 times fewer aarch64 instructions (7.7 against 2.2 million
per frame, not counting the 0.4 million of CPU drawing in the counts
above), and native code runs about a fifth more of them per cycle on the
in-order core: 0.83 ms per million against 1.03. The other scenes move by
5% or less against the default build, within the noise of code layout.
Their counts move by +0.2% (GAME) to +4.3% (VDEF) on aarch64 and +0.5% to
+5.5% on x86-64, the same with native code off. That is what the feature
costs where it does not apply, from `Value`'s fixed layout, the lower chain
weight and where LLVM lays out `run_fused`. `unchecked-vars` stays ahead of
the jit build on every uncovered scene, because the jit build does not take
its unchecked reads; both features build together.

An earlier version tested every entry for `FastOp::Native` before the
interpreter's `match` (to run the replaced entry when native code
declined): on the device, VDEF took 15% and a function DEF loop 20% longer
with native code off, and aarch64 counts of the DEF loop rose by 12%. The
`Native` arm inside the `match` costs nothing on other entries; the price is
that a region native code declines runs its head's first instruction
through `step`.

### Compiling

| Program | Regions | Entries | Code (aarch64) | Device | x86-64 |
|---|---|---|---|---|---|
| 40 loops of four statements | 40 | 240 | 55,356 bytes | 254 ms | 38 ms |
| TPERF (6262 entries) | 3 | 7 | 1,564 bytes | 28 ms | 5.9 ms |

On the device a region of six entries takes 6.4 ms to compile, 1.06 ms per
entry, and the largest TPERF region (three entries) 3.8 ms; x86-64 is 6.7
times as fast. Making Cranelift's description of the machine takes 35 to 80
µs once per thread. TPERF's other 20 ms on the device go to computing every
entry's native form, which allocates for each of its 6262 entries. TPERF
loads in 62 ms with the feature against 35 ms without. Native code is
about 230 bytes of aarch64 per entry, 270 of x86-64.

Compiling every loop at load is too slow for large programs on the device:
a program of 400 loops would wait two and a half seconds. Stage 2 compiles
a loop only when it has run often, and computes native forms only for the
entries of such loops.

### Size and build time

| | Default | Jit |
|---|---|---|
| aarch64 `smilebasic-check`, `dist`, stripped | 6.13 MB | 7.70 MB |
| x86-64 `smilebasic-check`, `release`, stripped | 7.29 MB | 11.63 MB |
| aarch64 `run_fast` | 45,436 bytes | 47,300 bytes |
| Clean x86-64 `release` build of `smilebasic-check`, CPU | 105 s | 224 s |
| The same, wall, 16 threads | 40 s | 67 s |
| `dist` cross-build for aarch64 after a change in `sb-core` | 40 to 70 s | 71 to 137 s |

The clean builds ran while the machine also ran qemu; the CPU times are the
better guide.

## Cranelift 0.137

Stage 2 moved from Cranelift 0.124.3 to 0.137.1, which needs the
workspace's `rust-version` of 1.97 (it was 1.87). The port changed three
kinds of call: loads and stores take `MemFlagsData::trusted()` (no trap,
aligned, the same as `MemFlags::trusted()`), the `icmp_imm` and `iadd_imm` instructions
became builder helpers that emit an `iconst` (`_imm_s`, the same numbers
for every type narrower than i128), and `finalize` takes the target's
frontend config. The instructions used keep their documented semantics,
the settings set are the same, and the settings added since (x86-64
AVX-VNNI, AVX512-VNNI, APX; aarch64 DotProd, I8MM, `csdb`; Mach-O
compact unwind) are off. `isa::lookup` still enables no host extension.

x86-64, `release`, `perf stat -e instructions:u`, the median of three
runs of 3200 against 12800 iterations; compile times the median of seven
runs of `--bench`:

| | 0.124.3 | 0.137.1 | Change |
|---|---|---|---|
| Empty FOR, instructions per iteration | 40.3 | 38.4 | -4.7% |
| VINT's loop | 97.9 | 91.8 | -6.2% |
| Counters | 181.0 | 177.8 | -1.8% |
| IF chain | 137.4 | 125.1 | -9.0% |
| Scalar reals | 238.9 | 239.7 | +0.3% |
| TPERF's VINT, millions per frame | 2.060 | 1.934 | -6.1% |
| VINT with `SB_JIT=0` | 8.773 | 8.774 | 0.0% |
| Compiling 40 loops of four statements (40 regions, 240 entries) | 35.8 ms | 36.6 ms | +2.3% |
| The same, per region; per entry | 894 µs; 149 µs | 915 µs; 152 µs | |
| Compiling TPERF's 2 hot regions (4 entries) | 1.29 ms | 1.29 ms | 0% |
| Code per entry, the 40 loops | 274.5 bytes | 269.2 bytes | -1.9% |
| TPERF's code | 1,151 bytes | 1,133 bytes | -1.6% |
| `smilebasic-check` with the feature, stripped | 11.64 MB | 12.13 MB | +0.49 MB |
| Clean `release` build of it, CPU (8 jobs) | 218 to 223 s | 248 to 260 s | +30 to 40 s |
| The same, wall | 42 to 51 s | 65 to 71 s | |

The default build takes 106 s of CPU and 29 s wall and is 7.29 MB
stripped. VREAL, VDEF and GAME, which native code does not cover, count
the same with both versions.

aarch64, the `dist` build under qemu's Cortex-A35 model, 3200 against
6400 iterations:

| | 0.124.3 | 0.137.1 | Change |
|---|---|---|---|
| Empty FOR, instructions per iteration | 46.9 | 43.3 | -7.7% |
| VINT's loop | 119.4 | 108.0 | -9.5% |
| Counters | 210.7 | 197.7 | -6.2% |
| IF chain | 157.5 | 140.3 | -10.9% |
| Scalar reals | 280.5 | 268.1 | -4.4% |
| `smilebasic-check` with the feature, stripped | 7.70 MB | 7.95 MB | +0.25 MB |

The default aarch64 build is 6.13 MB. TPERF's checksums at 400 and 3600
frames are `e8e5f6dc467db861` and `a6e1ed07824b1ad8` in the default
build and with either version, on x86-64 and with 0.137 on aarch64 under
qemu. The device has not run 0.137.

## Array elements through helpers

The first half of stage 3 has three parts. INC is fused as `+`, in all
builds. `ForCheck` has a native form. Array elements are reads and writes
through helpers.

### What made the change

Arrays alone gained nothing in games. The loops that touch arrays are
`FOR I=0 TO N-1` loops, whose test (`ForCheck`) runs every iteration and
had no native form, so their regions never came back to their heads. In
GAME's face loop, `INC C` (`Op::Append`, which had no fused form) also
ended the region, 557 times a frame. A census of the units that programs
execute, made before this work and not repeated here, gave the share in
loops native code could take, without and with arrays and `ForCheck`:
TPERF's GAME 0 and 77%, GARRAY 0 and 100%, and two games outside this
repository 0 and 97%, 0 and 36%.

### INC

INC compiles to `Op::Append`, which appends a string in place, so that a
DEF's parameter that grows grows the caller's string. On numbers it is
`ops::binary(Add)`. The fuser now takes it as `+` in chains and in the
entries `Binary`, `Swapped`, `SwappedStore`, `Under` and `UnderStore`.
An entry or a step does its work only on numbers, so a string leaves it
to `code`, which appends it. `tests/fused.rs` has INC on integers, reals,
overflow, NaN, -0, elements and strings, and checks that INC on numbers
leaves nothing to `code`; `tests/fuse_random.rs` makes INC statements of
every kind of target.

### `ForCheck`

`sb-jit`'s jump condition `Cond::Within { value, limit, step }` is
`value <= limit` when `step` is 0 or more, `value >= limit` otherwise, on
integers and reals: a real step is 0 or more by `>=`, so -0 counts up and
a NaN down. It fails on anything but numbers, which is exactly where
`vm::for_continues` fails. A test runs it on every triple of the 29
operator values as counter, TO and STEP, with STEP from a place and
carried as a constant.

### Helpers

`Step::Call` calls an `extern "C"` function at an address that is a
constant in the code, with a pointer to `Ctx` and up to four arguments:

- `Arg::Address(place)`, a pointer to a place, from the address function,
  so that it counts in `need`;
- `Arg::Number(operand)`, a number as a `u32` tag and a `u64` payload (the
  integer sign-extended, or the real's bits), read from a place, a hidden
  value or a constant, and checked to be a number before the call.

Native code never writes a `Value` in scratch memory for a helper to read.
The helper returns a status, and any status but `HELPER_OK` fails the
region at the last commit. A result comes back in `Ctx::out`, a tag and
payload bits; native code compares the tag in full with the integer and
real tags before it stores the number. A destination that holds a string
or an array fails before the call, so a helper that did its work is the
last thing its call does.

`jit::helpers` has four helpers: `base[i]`, `base[i,j]`, `base[i]=v` and
`base[i,j]=v`. Each takes the array's place and runs `vm.rs`'s
`element1`, `element2`, `set_element1` or `set_element2`, the functions
the fused interpreter runs. The rules for kinds, flat indexes, shapes,
ranges, real indexes truncated toward zero, and `stored_int` for a real
stored into an integer array stay in `vm.rs`. A helper that declines
makes the region fail, and `step` raises the interpreter's error. Each
helper's body runs in `catch_unwind`; a panic is kept and `helpers::run`
raises it again once native code has returned.

The lowering: `Micro::Index1`, `Micro::Index2`, `Micro::StoreIndex1`,
`Micro::StoreIndex2` and `FastOp::Index1Store` become calls when the
array is in a variable (never a hidden place or a constant). The stack
forms and elements of three or four indexes stay with the interpreter.

What a helper declines, so that the region fails: a string array, a base
that is a string, a number or no value, an index out of range, two
indexes on an array of another shape, a real index outside the 32-bit
range or a NaN, a real too large for an integer array, a NaN stored into
one, a string stored into any array. A real stored into an integer array
(GAME's `DEPTH%[C]=-SZ#[A]`) succeeds, so GAME's regions do not reach the
failure cap: in TPERF's GAME scene alone, 400 frames, 4 regions of 24
entries make no failure.

`Native::enter` is out of line now. Inlined into `run_fused` with the
helpers in the binary, it made the interpreter count 1 to 2% more with
native code off: x86-64, `SB_JIT=0`, VINT's loop 479.5 to 489.8, VARRAY's
1210.3 to 1226.1. Out of line, 484.0 and 1214.5.

### Tests

- `jit.rs` compares native reads of `base[i]` and `base[i,j]` (indexes from
  places and carried as constants) and writes of `base[i]=v` and
  `base[i,j]=v` with the interpreter's functions, on 11 bases (integer,
  real and string arrays of one to three dimensions, an empty array, a
  string, numbers, an omitted value), over the 29 operator values as
  indexes and as stored values: the same bits, or a failure exactly where
  the interpreter's function declines, with nothing written.
- `jit/helpers.rs` checks each helper against its function, and a helper
  whose array is mutably borrowed elsewhere: it returns `PANICKED` and
  keeps the panic. Through native code, the panic comes out of
  `helpers::run`.
- `sb-jit` tests the call step with dummy helpers: `Ctx`'s offsets,
  arguments of each kind, results to a place and to a hidden value, and
  the failures.
- `NATIVE_LOOPS` in `tests/fused.rs` has VARRAY's and GARRAY's loops,
  GAME's face loop, elements indexed by elements, a DEF's array argument,
  a function's local array, and loops in which a helper declines on one
  iteration; `tests/jit_native.rs` runs five array loops at the top level
  and in a DEF on its arguments, each entered once.
- `tests/jit_random.rs` makes half of its programs with array elements:
  integer, real and string arrays of one to three dimensions, flat and
  with too many indexes, indexes at and past the edges and not numbers,
  reals, NaN and strings stored into each kind, a variable that names one
  array and then another or none, two variables naming one array, arrays
  in a DEF's arguments, a function's local array, PUSH, POP, RESIZE, FILL
  and reassignment on one iteration, INC of elements, elements indexed
  by elements, and statements with elements before and after a `Commit`.
  `common::state` hashes every element of every array. In the default run
  of 300, native code runs in 84 of the 139 that compile with arrays.
  A long run, `SB_JIT_PROGRAMS=36000` in a `release` build (20 minutes on
  one x86-64 core), passed: 35,638 programs compiled, native code ran in
  24,704, and in 11,359 of the 17,844 with arrays.

### Numbers

x86-64, `release`, `perf stat -e instructions:u`, the method of
[benchmarking.md](benchmarking.md). Before is the branch with stage 2;
after has all of the above. Instructions per iteration (3200 against 6400
iterations in a DEF; the FOR loops of 64 iterations per outer iteration,
50 against 100):

| Loop | Default | Jit, `SB_JIT=0` | Jit |
|---|---|---|---|
| Empty FOR | 157.6 to 158.7 | 166.0 to 164.6 | 37.8 to 37.1 |
| VINT's | 472.8 to 473.5 | 479.7 to 483.9 | 94.1 to 92.4 |
| VARRAY's | 1204.6 to 1205.2 | 1210.4 to 1214.8 | 1208.9 to 484.1 |
| `J=I AND 255:M%[J]=M%[J]+1:C%[J]=M%[(J+1) AND 255]` | 719.2 to 718.6 | 734.2 to 738.8 | 734.0 to 435.7 |
| `INC C` | 620.6 to 227.5 | 654.6 to 242.2 | 654.8 to 63.4 |
| `J=I AND 255:INC M%[J]` | 1020.3 to 711.4 | 1081.0 to 746.9 | 1081.3 to 747.7 |
| `FOR K=0 TO N-1:NEXT`, per 64 | 21874.5 to 21919.2 | 23196.5 to 23451.9 | 23173.0 to 7963.8 |
| `FOR K=0 TO N-1:M%[K]=M%[K]+C%[K]:NEXT`, per 64 | 41548.5 to 41529.2 | 43157.7 to 43829.7 | 43123.5 to 25948.6 |
| 64 sprites' positions with `\|\|` in their tests, per 64 | 114580.8 to 114617.0 | 118580.4 to 119616.8 | 118624.4 to 118112.1 |

TPERF's scenes alone, millions of instructions per frame over frames 3 to
83, drawing included:

| Scene | Default | Jit, `SB_JIT=0` | Jit |
|---|---|---|---|
| VINT | 8.603 to 8.602 | 8.711 to 8.801 | 1.871 to 1.870 |
| VARRAY | 12.139 to 12.138 | 12.189 to 12.229 | 12.219 to 5.032 |
| GARRAY | 14.025 to 14.025 | 14.255 to 14.365 | 14.295 to 11.227 |
| GAME | 27.644 to 27.420 | 27.832 to 27.576 | 27.882 to 26.844 |
| SPMOVE | 77.858 to 77.858 | 78.148 to 78.086 | 78.225 to 78.085 |

TPERF's checksums at 400 and 3600 frames stay `e8e5f6dc467db861` and
`a6e1ed07824b1ad8` in the default build and in the jit build with native
code on and off.

VARRAY's loop natively takes 484 instructions for four element accesses
and its operators; VINT's loop, two statements on variables, takes 92.
That puts a helper call at about 95 instructions (an estimate from these
two counts): the call, the `RefCell` borrow, the matches on the value and
the array's kind, the bounds check, and the result through `Ctx::out`.
GAME gains 3.7% of a frame that is mostly drawing on x86-64. The FORs with a computed TO count 1.1 to 1.6%
more with `SB_JIT=0` than before; that is the jit build's interpreter and
where LLVM puts `run_fused`'s code, not traced further.

Compiling: TPERF's GAME scene compiles 4 regions of 24 entries, 15,261
bytes of x86-64, in 4.6 ms; VARRAY 3 regions of 8 entries in 1.7 ms.

aarch64, the `dist` build cross-built by `tools/build_handheld.py --jit`,
counted under qemu's Cortex-A35 model, instructions per iteration (3200
against 6400; the FOR per 64 iterations, 50 against 100):

| Loop | Jit, `SB_JIT=0` | Jit |
|---|---|---|
| Empty FOR | not run | 43.4 to 43.5 |
| VINT's | 465.8 to 460.5 | 108.1 to 110.9 |
| VARRAY's | 1215.1 to 1187.9 | 1215.1 to 443.2 |
| `J=I AND 255:M%[J]=M%[J]+1:C%[J]=M%[(J+1) AND 255]` | 715.2 to 703.0 | 715.0 to 408.2 |
| `FOR K=0 TO N-1:M%[K]=M%[K]+C%[K]:NEXT`, per 64 | not run | 41461.7 to 24862.4 |

Two runs of one binary differed by up to 6 instructions per iteration on
the short loops under qemu (an earlier run gave 37.3 and 101.4 for the
first two rows before), so moves of that size are noise there.
`tools/build_handheld.py --jit --test` passes under qemu (35 test
binaries, 1,317 tests), and TPERF's checksums at 400 and 3600 frames are
the same with native code on and off. The aarch64 `smilebasic-check`
grows from 8,055,664 to 8,071,808 bytes (`dist`, not stripped).

Not measured: device times, aarch64 counts of the default build and of
TPERF's scenes, the `unchecked-vars` build, Miri with the feature on.

### For the second half: inline access

The second half reads and writes elements in native code through views
of the arrays a call uses. What this half found that bears on it:

- Within one call of native code no array can be resized, replaced or
  dropped. PUSH, POP, RESIZE, FILL, SORT and COPY are calls, which end a
  region. A write over a place that holds an array fails, and a move of
  anything but a number fails, so a variable names the same array, or no
  array, for the whole call. Between calls anything can change, so a view
  is valid for one call only.
- Two places can name one array (`W2=W`, a DEF's argument). Views of the
  same array share its data, so a write through one must be visible to a
  read through the other: no element may be kept in a register across a
  write to an array of the same kind.
- The rules to keep: one index on any array is flat; two indexes need
  exactly two dimensions; an index is a number, a real truncated toward
  zero when it is above -2147483649 and below 2147483648, and a negative
  one is out of range; a real stored into an integer array must be within
  -2147483648 to 2147483647 (`stored_int`), and a NaN goes to `step`,
  which stores 0; an integer stored into a real array is converted; string
  arrays stay with the interpreter. The element tests above check any new
  form against the same functions.
- An array is `Rc<RefCell<Array>>`, its dimensions a `Vec<usize>` and its
  data an enum of `Vec`s. Native code cannot read that layout. A view
  that Rust fills before the call (data pointer, length, kind, the two
  dimensions) avoids fixing `Array`'s layout, and needs the region to name
  its base places, which the lowering knows. A borrow of the `RefCell`
  held elsewhere must still fail; it cannot happen within `run_fused`.
- Setting up views costs per call, per array. GAME's regions run many
  iterations per call, but a function like `LD` in `tests/jit_random.rs`
  enters a loop of four iterations on each call: a view per call may cost
  more there than the helpers do.
- The checks that stay per access: the index's kind and range against the
  view's length, 2 or 3 instructions each, the `need` argument extended to
  the view.
- What else ends game loops now: `&&` and `||` (`LogicalAnd` and
  `LogicalOr`, which have no native form: the sprite loop above), pure
  builtins (stage 4), and the stack forms of elements, which the fuser
  picks where a chain cannot take a statement, such as `INC M%[J]`.

## Array elements through views

The second half of stage 3 has two parts. Native code reads and writes
array elements itself, through a view of each array. Pure builtins in
chains are calls of helpers.

### The census

Before the change, a census counted what native code ran and what ended
it, in TPERF's GAME, GARRAY, VARRAY, SPMOVE and VINT scenes run alone
and in ten games outside this repository, with the input scripts and
frames of the earlier census. It is scratch instrumentation of the
`jit` build, not in the repository: it counts the units native code runs
and the units the interpreter runs, and groups the interpreted units by
iteration (from one jump back to the next, or to native code) with the
entries without a native form that the iteration met. An iteration
whose only such entries are of one kind is work that a native form of
that kind frees.

| Run | Units per frame | Native before | Native after | Native calls per frame | What the interpreted rest meets |
|---|---|---|---|---|---|
| VINT | 594,095 | 100% | 100% | 1 | |
| VARRAY | 650,095 | 100% | 100% | 1 | |
| GARRAY | 370,108 | 100% | 100% | 1 | |
| GAME | 191,961 | 79.5% | 79.5% | 2 | 16.3% GTRI and stack-form elements, 3.3% SPOFS, stack-form elements and expressions |
| SPMOVE | 174,625 | 0% | 0% | 0 | 99.9% SPOFS and the stack form of `\|\|` |
| Game with a COS loop | 37,425 | 0% | 89.5% | 2.3 | 88.4% COS alone, before |
| Game with GLINE loops | 181,149 | 35.7% | 36.9% | 23 to 46 | 24% GLINE in a DEF; DEF calls, other builtins |
| Eight other games | 4,537 to 1,000,000 | 0 to 97.5% | the same | | host commands (SPOFS, SPVAR, SPUSED, SPHITSP, TOUCH, GLINE, GTRI), DEF calls and GOSUBs, string builtins |

Every scene and game gave the same checksum before and after. The pure
builtins were the one kind whose native form frees work by itself: in
the game with a COS loop, 88% of its units. `&&` and `||`, which the
fuser makes into stack entries (a comparison pushed, `Truthy`,
`JumpIfFalse`), and the stack forms of elements (`Index1Vars`, the form
of `INC M%[J]` and of a host command's arguments) were never the only
blocker of an iteration in these runs: they share their loops with host
commands, which stay with the interpreter until stage 5. They are left.

GAME runs natively for 79.5% of its units, entering native code twice a
frame for 76,000 units each time, so what this half changes for GAME is
the speed of those units, not their share. Its other fifth is the loops
that draw the faces (GTRI) and move the sprites (SPOFS).

### Views

`sb_jit::View` is a `#[repr(C)]` struct: a data pointer, the length as
integers (`ints`) and as reals (`reals`), at most one of them not 0,
rows and columns for two indexes, and `filled`. A region with elements
has one view per place that holds an array, at most 64, numbered by the
code generator; `Ctx::views` points to them. `Native::enter` keeps a
buffer of them per region and sets each to `View::EMPTY` before every
call, so a view lasts one call.

A view is filled when a call first misses it. An access compares its
index with the view's length; while the view is empty, every index
misses, and the miss goes to a block that fails if `filled` is set,
sets it, calls the region's viewer and goes back to the access. A call
pays only for the arrays it touches, and only once per array. The
viewer is `helpers::view`: it reads the value in the place and, for an
integer or real array whose `RefCell` it can borrow mutably, fills the
view from the array's `Vec` through the `Array` API (`as_mut_ptr`,
`len`, the dimensions). Anything else, and an array borrowed elsewhere,
gets the empty view, so every access to it fails to the interpreter.
Rows and columns are set only for two dimensions whose product is the
length.

`Step::Load` and `Step::Store` take the array's place and one or two
index operands. For each access, native code:

1. converts each index: an integer as is; a real only above -2147483649
   and below 2147483648, truncated toward zero (`fcvt_to_sint_sat`
   after the range test); anything else fails;
2. for two indexes, compares them, as unsigned numbers, with the view's
   rows and columns, and takes `i * cols + j`;
3. compares the flat index, as an unsigned number, with `ints`; if it is
   below, the element is an `i32` at `data + 4 * index`; otherwise with
   `reals`, an `f64` at `data + 8 * index`; otherwise it misses;
4. loads, or stores: an integer into reals converted, a real into
   integers only from -2147483648 to 2147483647 and truncated toward
   zero (`stored_int`), a NaN or anything larger failing. Every check
   comes before the store.

A negative index is above 2^31 as an unsigned number, so it misses the
same as in `element1`. Step 3 is `sb-jit`'s `element()`, the only
function that computes an element's address. Loads and stores of
elements carry `MemFlagsData::trusted()` and neither `readonly` nor
`can_move`, so no element is kept in a register across a store, and two
names of one array (`W2=W`, a DEF's argument) see each other's stores.

The four element helpers of the first half are gone: nothing used them.

### Why a view stays valid for a call

A view's pointer is valid while the array's `Vec` is neither resized nor
dropped. Within one call of native code nothing can do either. Every
entry with a native form is listed in `jit::shape` and `jit::lower_micro`:
operators, moves, jumps, FOR tests, elements and pure builtins. The
commands that resize or replace an array (PUSH, POP, RESIZE, FILL, SORT,
COPY, ARYOP, LOADV and every other command) are `FastOp::Call` or
`FastOp::Host` entries, which have no native form and end a region. A
write over a place that holds a string or an array fails, a move takes
only numbers, and a helper's result is stored only as a number, so a
place that holds an array keeps it for the whole call and its `Rc` keeps
the array alive. The helpers native code calls are the viewer, which
only reads, and the pure builtins, which take numbers or read the one
value they are given. Between calls anything can change, which is why
views are emptied before each call. The [invariants](#memory-safety)
list the test for each part.

### Pure builtins

`Micro::Builtin` of one to three arguments, which the fuser makes only
for the functions `builtins::is_pure_call` names, is a call of
`helpers::pure_at`, `pure1`, `pure2` or `pure3`. The builtin's id is the
first argument, as a constant. One argument in a variable is passed as
the address of its place, so that `LEN` takes arrays and strings; other
arguments are numbers, checked before the call. The helper runs the
builtin's own function, the one `step` and the fused interpreter call,
and returns its number; an error or a result that is not a number makes
native code fail, and `step` raises the error.

### Tests

- `jit.rs`: native reads and writes on 13 bases (integer, real and
  string arrays of one to three dimensions, an integer and a real array
  of one element, an empty array, a string, numbers, an omitted value)
  over the 29 operator values as indexes and as stored values, from
  places and carried as constants, against `element1`, `element2`,
  `set_element1` and `set_element2`; a store through one name between
  two reads through another; a borrowed array; the views' buffer refused
  short or borrowed and emptied before a call; all 26 pure builtins on
  the 29 values, strings and arrays (pairs and triples of fewer), against
  the builtin's function.
- `sb-jit`: loads and stores through a test viewer, indexes past each
  end, a viewer that fills nothing (one call, then failures), a region
  without a viewer or with 65 arrays refused.
- `jit/helpers.rs`: the viewer on each kind of array and value, a
  borrowed array, a shape whose product is not the length.
- `tests/jit_native.rs`: arrays that PUSH grows between calls, a variable
  that names an integer array, a real array, a shorter array and a
  number in turn, a DEF's local array made again on each call, two names
  of one array; loops of pure builtins and a FOR to `LEN(D#)-1` entered
  once. `tests/fused.rs`'s `NATIVE_LOOPS` has the builtin loops too.
- `tests/jit_random.rs` calls pure builtins in its expressions: on
  numbers of every kind, on strings and arrays (`LEN`), and on values
  they refuse. In the default run of 300, native code runs in 194 of the
  295 that compile. A long run, `SB_JIT_PROGRAMS=36000` in a `release`
  build (35 minutes on one x86-64 core of a loaded machine), passed:
  35,690 programs compiled, native code ran in 24,198, and in 11,219 of
  the 17,839 with arrays.
- AddressSanitizer (nightly `-Zsanitizer=address`, x86-64): the unit
  tests, `fused`, `jit_native` and `jit_random` pass with no report.
  `fused`'s `many_loops_start_quickly`, a time limit of 10 s, takes
  12.7 s in that build and was skipped.

### Numbers

x86-64, `release`, `perf stat -e instructions:u`. Before is the first
half of stage 3; views is the first commit of this half, builtins the
second. Instructions per iteration, 3200 against 6400 iterations in a
DEF (the FOR loops per outer iteration, 50 against 100):

| Loop | Default | Jit, `SB_JIT=0` | Jit before | Jit, views | Jit, builtins |
|---|---|---|---|---|---|
| Empty FOR | 157.9 | 165.9 | 38.8 | 39.2 | 37.1 |
| VINT's | 472.6 | 483.8 | 91.6 | 91.6 | 91.8 |
| VARRAY's | 1204.9 | 1214.0 | 487.1 | 192.8 | 190.9 |
| `J=I AND 255:M%[J]=M%[J]+1:C%[J]=M%[(J+1) AND 255]` | 718.8 | 738.9 | 435.6 | 241.6 | 242.9 |
| `J=I AND 255:INC M%[J]` | 711.1 | 746.8 | 748.3 | 746.3 | 747.8 |
| `FOR K=0 TO N-1:NEXT`, 64 iterations | 21936.7 | 23436.7 | 7822.2 | 7978.7 | 7939.4 |
| `FOR K=0 TO N-1:M%[K]=M%[K]+C%[K]:NEXT`, 64 | 41564.1 | 43797.7 | 25965.8 | 17807.4 | 17813.4 |
| 64 sprites' positions with `\|\|` in their tests | 114562.4 | 119637.8 | 117884.7 | 116141.8 | 116079.4 |
| VREAL's (`SQR`, `SIN`) | 744.5 | 769.3 | not run | 768.9 | 338.0 |
| `R=R+ABS(I-3000)+MIN(I,K):X#=MAX(X#*0.5,I*0.25)` | 1136.0 | 1091.0 | not run | 1091.3 | 713.1 |
| `FOR K=0 TO LEN(M%)-1:NEXT`, 256 iterations | 109944.0 | 115832.3 | not run | 115749.6 | 45877.5 |

The default and `SB_JIT=0` columns are of the last commit; before it,
the default build counted the same within 0.5% (it compiles the same
code), and `SB_JIT=0` within 0.3%.

TPERF's scenes alone, millions of instructions per frame over frames 3
to 59, without composing the screen (a scratch switch of the
measurement builds, `SB_BENCH_SKIP_DRAW`, that skips `render` but on
the frames the checksum takes): the program and the commands it calls,
which is what the device's program time measures.

| Scene | Default | Jit, `SB_JIT=0` | Jit before | Jit now | Now against default |
|---|---|---|---|---|---|
| VINT | 8.567 | 8.766 | 1.850 | 1.850 | -78.4% |
| VARRAY | 12.103 | 12.193 | 5.020 | 2.135 | -82.4% |
| GARRAY | 8.282 | 8.622 | 5.524 | 3.811 | -54.0% |
| GAME | 7.029 | 7.184 | 6.660 | 6.134 | -12.7% |
| SPMOVE | 6.092 | 6.321 | 6.320 | 6.321 | +3.8% |
| VREAL | 6.726 | 6.960 | 6.960 | 3.176 | -52.8% |

With the screen composed, frames 3 to 83, the jit build now counts VINT
1.871, VARRAY 2.136, GARRAY 9.500, GAME 26.258, SPMOVE 78.089 and VREAL
3.198 million per frame (with `SB_JIT=0` 8.802, 12.230, 14.368, 27.582,
78.089, 6.997). TPERF's checksums at 400 and 3600 frames stay
`e8e5f6dc467db861` and `a6e1ed07824b1ad8` in the default build and in
the jit build with native code on and off, after each commit.

SPMOVE gains nothing (its loop calls SPOFS) and costs the jit build 3.8%:
the price of the feature where it does not apply, as in the first
half's table. GAME's frame, 6.134 million instructions, is now 79.5%
native by units, but its units are cheap and its host commands are not:
most of its instructions are GTRI, SPOFS and the other commands.

Compiling: GAME's scene, 400 frames, compiles 5 regions of 26 entries,
22,333 bytes of x86-64, in 6.1 ms (the median of three runs); before,
4 regions of 24 entries, 15,261 bytes, in 4.6 ms. An element access takes three blocks
(the integer path, the real path, the refill), which is most of the
growth in bytes. On the device compiling is about 6.7 times as slow
(see Backend), so about 41 ms once at the start of the scene.

aarch64, the `dist` build cross-built as `tools/build_handheld.py
--rootless` builds it, counted under qemu's Cortex-A35 model,
instructions per iteration (3200 against 6400; the FOR per 64
iterations, 50 against 100):

| Loop | Default | Jit, `SB_JIT=0` | Jit before | Jit now |
|---|---|---|---|---|
| Empty FOR | 131.0 | 143.2 | 45.4 | 43.5 |
| VINT's | 428.9 | 460.1 | 107.9 | 108.6 |
| VARRAY's | 1138.0 | 1187.6 | 443.9 | 190.2 |
| `J=I AND 255:M%[J]=M%[J]+1:C%[J]=M%[(J+1) AND 255]` | 668.2 | 703.0 | 408.3 | 253.7 |
| `FOR K=0 TO N-1:M%[K]=M%[K]+C%[K]:NEXT`, per 64 | 37576.0 | 40625.4 | 24680.2 | 18067.2 |
| VREAL's | 721.7 | 728.4 | 727.6 | 373.0 |
| `R=R+ABS(I-3000)+MIN(I,K):X#=MAX(X#*0.5,I*0.25)` | 1028.2 | 1007.4 | 1000.2 | 620.1 |

The same scenes without composing the screen, millions of instructions
per frame over frames 40 to 46, after every loop has compiled (frames 3
to 6, which the first half used for aarch64, include Cranelift's
compiling and count GAME's jit build at 15.8 million):

| Scene | aarch64 default | aarch64 jit, `SB_JIT=0` | aarch64 jit before | aarch64 jit now | Now against default | x86-64 default | x86-64 jit now | Now against default |
|---|---|---|---|---|---|---|---|---|
| GAME | 6.214 | 6.378 | 5.426 | 4.773 | -23.2% | 7.171 | 5.370 | -25.1% |
| VARRAY | 11.421 | 11.921 | 4.512 | 1.981 | -82.7% | 12.095 | 2.005 | -83.4% |
| GARRAY | 7.467 | 8.011 | 5.106 | 3.657 | -51.0% | 8.187 | 3.539 | -56.8% |
| SPMOVE | 5.547 | 5.882 | 5.883 | 5.881 | +6.0% | 6.128 | 6.361 | +3.8% |
| VINT | 7.766 | 8.321 | 2.072 | 2.075 | -73.3% | 8.557 | 1.790 | -79.1% |
| VREAL | 6.508 | 6.574 | 6.573 | 3.479 | -46.5% | 6.716 | 3.112 | -53.7% |

Frames 40 to 46 are GAME's steady frames. Frames 3 to 59 hold its
bursts (2000 sprites set at frame 30, cleared at 50), whose host
commands dilute the gain to 12.7%. `tools/build_handheld.py --rootless
--jit --test` passes under qemu (35 test binaries, 1,324 tests), and
TPERF's checksums at 400 and 3600 frames are the same in the aarch64
default build and the jit build with native code on and off. The
aarch64 `smilebasic-check` grows from 8,074,832 to 8,092,944 bytes
(`dist`, not stripped).

Not measured: device times (the device was not reachable; the kit is
ready), the `unchecked-vars` builds, Miri with the feature on, aarch64
compile times.

### Limits

- A view lasts one call. A loop entered often for few iterations (a
  DEF like `LD` of `tests/jit_random.rs`, four iterations per call)
  fills its views on each call: one viewer call per array per call.
- Elements of the stack entries (`Index1Vars` and the others), of three
  and four indexes, and of string arrays stay with the interpreter; so
  do the pure builtins that are entries of their own (`FastOp::Builtin`)
  and builtins of more than three arguments.
- A pure builtin costs a helper call, which builds its arguments as
  values: `FOR K=0 TO LEN(M%)-1` spends about 55 instructions per
  iteration on `LEN`.

### The stop rule

Stage 3 must gain 10% on GAME's program time on the device, or the
feature stays an experiment. In GAME's steady frames, its program runs
23.2% fewer aarch64 instructions than in the default build (25.1% on
x86-64), and 12.7% fewer on x86-64 over frames 3 to 59 with the bursts.
Against the jit build with native code off it is 25.2% on aarch64.
Native code took 12.7% off the default build's count in the first half
and the rest here. Device time does not follow instruction counts
one for one: the in-order Cortex-A35 ran the prototype's native code
about a fifth faster per instruction, and GAME's host commands, most of
its instructions, run the same in every build. The jit build's own
interpreter costs 2.6% more on GAME and 6.0% more on SPMOVE where native
code does not run. The device run decides; until then the 10% is
plausible, not shown.

## Regions that continue after calls

Stage 5. Until it, a loop that calls a host command (`SPOFS`, `GTRI`) or
a builtin that is not pure had no region, because no native path led
back to its head. This section is the design, what was built from it and
what it measured.

### What was chosen

Native code does not make the call. It returns before the call's entry, the interpreter makes the call with the code it has
(`run_fast`, `host_call`, `builtin_call`), and the entry after the call is
a second way into the same region, a *resume point*. Three parts:

1. **Resume points.** `attach` puts `FastOp::Native` at each entry of a
   loop that has a native form and follows a `Host` or `Call` entry
   (and at some statements:
   [Resume points at statements](#resume-points-at-statements)). The head record of a resume point
   names its loop's head. `Native::enter` runs the loop's code from there
   if the loop has code, and the replaced entry otherwise. A region's
   function starts with a jump table over its entry points, indexed by
   `Ctx::entry`; an index outside the table leaves without progress.
2. **Stack values.** The arguments of a call are stack entries (`Push`,
   `Push2`, `Vars`, `Binary`, `Swapped`, `Under`, `Unary`, `Truthy`,
   `Index1Vars`, `Reverse`, `Swap`, a chain's `Micro::Push`), and so are
   `&&`, `||` and what takes a call's result (`Store`, `JumpIfFalse`,
   `JumpIfTrue`, `SwappedStore`, `UnderStore`, `StoreIndex1Vars`). The
   lowering follows the stack's depth from the head (0) through each
   entry and names the value at depth `i` `Operand::Stack(i)`, a number
   that native code keeps in a register across entries. Every entry of a
   region has one depth at its start; an entry reached at two depths, a
   depth above 16, or a pop below the depth at the head leaves the entry
   out. Only numbers are stack values: a `Push` of a string or an array
   leaves native code before that entry, without counting as a failure.
3. **Handing the stack over.** Wherever native code returns (the next
   entry is outside the region, the budget, a failure), it writes the
   stack values of that point to `Ctx::stack` and their count to
   `Ctx::depth`, and `Native::enter` pushes them on the VM's stack, in
   Rust. At a resume point of depth `d`, `enter` takes the top `d` values
   off the VM's stack into `Ctx::stack` first, and runs the replaced
   entry instead if one of them is not a number or the stack above the
   running DEF's base is not `d` deep. The VM's stack holds, at every
   point where the interpreter runs, what it would hold without native
   code.

Nothing else changes: values in places are in memory at every entry
boundary already (only hidden places and stack values live in
registers), and a region still returns `EXIT` or `FAIL` with `pc` and
`left`.

### Why not a helper that makes the call

The other candidate was a `Step::Call` of a helper that runs `host_call`
from inside native code. It saves the return and the entry. It was
rejected for three reasons.

- **The call needs the whole VM.** `host_call` uses the stack, the
  frames, the DATA position, the host and the work counters, while
  `run_fused` holds the globals and locals borrowed in its `Vars` view
  for native code. A helper would reach the VM through a raw pointer
  under those borrows, or `run_fused` would have to give them up around
  every region. With the return, the interpreter's own code makes the
  call from where it makes it now, under Rust's checks.
- **Views would have to end inside a call.** A host command or builtin
  can resize, replace or drop an array. With a helper, native code would
  have to forget every view after each such call, and a missed reload is
  a use after free. With the return, the rule stays "a view lasts one
  call of native code": the command runs between two calls, and `enter`
  empties the views before each. The memory-safety argument of
  [Why a view stays valid for a call](#why-a-view-stays-valid-for-a-call)
  holds word for word.
- **Every outcome would need a second path.** An error that puts the
  arguments back, `Retry` for a command that waits a frame, the stack's
  room, the work report, a callback that continues in another slot:
  `run_fast` and `settle` handle them, and rule 2 would need each
  reproduced from a native frame.

The price is one return and one entry per call, which
[What a call costs](#what-a-call-costs) counts: about 350 instructions
where a helper call is about 95. The host command's own instructions
stay in either design (`SPOFS K,X#[K],Y#[K]` runs about 700 in
`host_call` and the host), so a loop of host commands gains tens of
percent of its program time, not a factor.

Splitting a loop into one region per stretch between calls was the
third candidate. It is the same design with more functions, more
`FastOp::Native` records and no shared entry code, so it was dropped.

### Exactness

- **Budget and `pc`.** Native code leaves before the call's entry with
  the `pc` and `left` it has today for an entry outside the region.
  `run_fused` tests the budget for the call's entry and stops for
  `run_fast`, the same as when it reaches the entry by itself. A resume
  point is entered where `run_fused` stopped before it, after its test
  of the entry's length, as a head is.
- **Errors.** The call is made by `host_call` or `builtin_call` with its
  arguments on the VM's stack, so an error names the same argument and
  leaves the same stack. A failing stack entry returns `FAIL` at that
  entry's address with the stack values from before it, which is the
  state the fused entry leaves when it cannot do its work.
- **Ending a frame, stopping, waiting.** `Retry` and every status of a
  host call reach `settle` from `run_fast`, not from native code.
- **Debugger, TRACE, watches, the speed model.** They turn fused code
  off ([What turns it off](#what-turns-it-off)), and native code with
  it. A command that sets one of them takes effect at `run_code`'s next
  test, before any resume point runs.
- **Callbacks and other slots.** After a call that leaves the running
  program in another slot, `run_fast` returns to `run_code`; a resume
  point is entered only where `run_fused` stopped at its address in the
  program that holds its table, and `enter` compares the address with the
  record's.
- **Variables the call changes.** A command's results come back on the
  stack and are stored by the entries that follow; an array or string
  it changes is reached through the place again after the call. Native
  code holds nothing across the call but the stack values, which only
  the program's own entries can read.
- **Registers.** At a resume point native code reads the tables and the
  budget from `Ctx` as at the head, and the stack values from
  `Ctx::stack`. It keeps no value of a place.

A wrong depth is the new way to be inexact: taking one value too many
or too few off the VM's stack. The depth is fixed by the entries'
kinds: a `Host` or `Call` entry takes `argc` values and leaves
`want.count()`, which `host_call` and `builtin_call` enforce or raise
an error. `enter` also compares the VM's stack with the depth it
expects, above the base of the running DEF's frame (or of the running
EXEC), and runs the replaced entry on a mismatch.

### Memory safety

Native code gets two more kinds of access, both at constant offsets
from `Ctx`: `Ctx::entry` and `Ctx::depth` (a `u32` each) and the 16
numbers of `Ctx::stack`. No address depends on a run-time value: the
depth of every point is a constant of the code, at most 16, and the
jump table bounds its index in the generated code. The VM's stack is
touched only by `Native::enter`, with `Vec::push` and `Vec::pop`. New
rows of the [invariants](#memory-safety):

| Invariant | Established by |
|---|---|
| Native code starts only at an entry of its region | the function's first instruction is a `br_table` on `Ctx::entry` whose default leaves with the `pc` and `left` it was given, which `enter` treats as no progress; `enter` takes the index from the code's own list of entry addresses. Test: every index from 0 to past the table on a region with resume points |
| Stack values stay inside `Ctx::stack` | `sb-jit` refuses a region that names `Stack(16)` or more, or an entry or exit with a depth above 16; offsets are constants. Test: a region at the cap and one past it |
| What `enter` pushes is what native code wrote | native code writes `depth` and that many numbers before each return; `enter` reads at most 16, and only tags of integers and reals become values (any other tag is a bug in the code generator, not something a program can cause, and ends the program with `Internal Error` before a push) |
| The VM's stack is as deep as a resume point expects | `enter` compares the stack above the running frame's base with the entry point's depth and takes only numbers; otherwise the replaced entry runs. Test: a resume point reached with a string result, and one reached by a `GOTO` from a deeper statement |
| A view does not outlive a call the interpreter makes | the call runs between two calls of native code, and each starts with its views empty or filled from the places as they are then (the row on views above). Tests: `views_last_one_call` extended with loops in which a builtin (PUSH, COPY, a base assigned again) or a host command that is given the array changes it between a native read and a native write of one iteration |

`sb-jit` still knows nothing of SmileBASIC: it gets entries with a
depth, steps on `Stack(i)` operands and a list of entry points.

### Resume points at statements

A call is not all that the interpreter keeps. A string pushed
(`FastOp::Str`), an array on the stack (`INC M%[J]`, `Index1`), PRINT
and every `Slow` entry have no native form, and nothing says how they
leave the stack. But at the start of a statement, and at a jump to one
or to the head (a NEXT's or a WEND's jump back, an ELSE's jump over),
the stack is as deep as at the loop's head: `jit::level`. So when the
walk from the head has nothing left to follow, it goes on from the next
such entry it has not reached, which becomes a resume point of depth 0.
`enter` still compares the VM's stack with that depth.

Only a loop that does not come back to its head natively gets these. In
one that does (calls in a rare branch), they pulled the code behind them
into the region, which doubled its size and ran VINT's and GARRAY's
loops 7 to 8% slower; such a loop resumes after calls only.

### What a call costs

Counted exactly: qemu-x86_64's log of executed blocks, summed by
function, as the difference of two runs of a loop program. One
iteration of three scalar statements and `R=RND(8)`, a host command:

| Where | Instructions |
|---|---|
| native code, with its return and start | 411 |
| `Native::enter` | 276 |
| the stack value handed over and taken again | 67 |
| `run_fast`, with `run_fused`'s start and end | 178 |
| `host_call` and the command | 330 |

Against the same statements without the call (329 natively), the call
adds about 350 beyond what the interpreter spends on it. `enter` is
long, not slow in one place: about fifty short blocks (records, the
depth, the `RefCell` of its scratch space, the tables, the `Ctx`, the
counts). Taking the values with `pop`, pushing in a loop of its own and
judging a region only every 64th call took out about 70.

Views cost more. A region that left for a call filled each view again
at its first use, a helper call of about 95 instructions and the
filling. Now a record remembers which views calls from it filled, and
`enter` fills those before the next call from the same
`helpers::describe`: about 80 a view. `Code::run` takes a view that is
empty or filled so. Native code counts a fill in `Ctx::fills` before it
touches a view, so `enter` writes the views empty only after a call
that counted one, and the `Ctx` is kept between calls with them.

Loops, instructions per iteration on x86-64:

| Loop body | Default | `jit`, `SB_JIT=0` | `jit` |
|---|---|---|---|
| four statements on four real arrays | 1,790 | 1,908 | 661 |
| the same and `SPOFS K,X#[K],Y#[K]` | 2,634 | 2,789 | 2,131 |
| `SPOFS K,X#[K],Y#[K]` alone | 1,010 | 1,061 | 1,073 |

The second is 19% under the default build. Without any cost for the
call it would be about 1,510.

### What a region is worth

Native code that is entered often for little loses. Three rules keep
such regions out, all on estimates in machine instructions
(`jit.rs`: `ENTER_COST` 350, `FILL_COST` 175, `PREFILL_COST` 80,
`ENTRY_SAVES` 30, `UNIT_SAVES` 8, `COMPILE_COST` 1,000,000 per entry):

- **At `attach`.** A loop that comes back to its head only through
  resume points is entered at least twice per iteration. It gets
  records only if its entries, each run once, save at least two calls'
  cost. TPERF's VDEF loops (a NEXT and a DEF call) are left alone.
- **When to compile.** A loop is compiled when its head has run often
  enough for the interpreter to have spent about the cost of compiling
  it more than native code would have: entries times `COMPILE_COST`,
  divided by what the entries save in one pass, and at least 200 runs.
  The runs are estimated from instructions run, not counted one by one
  ([below](#entering-native-code-outside-the-dispatch-loop)).
  A loop of 64 entries that ran five times a frame was compiled after
  200 runs, for 21 ms, to save what 5,000 frames would pay back; it now
  waits for about 18,000 runs. VINT's loop still compiles in its first
  frame; GAME's face loops about 20 frames later than before.
- **While it runs.** Each call adds what it ran, times the region's
  saving per instruction of the program, less the call's cost and its
  views'. A region whose sum is negative, looked at every 64 calls, is
  given up, like one that keeps failing. GAME's GTRI loop (56
  instructions of the program per call, with six views) goes this way;
  SPMOVE's (69, with four) stays.

A record is live or not: a resume point is live while its loop has code
that is not given up, a head until its loop fails to compile or is given
up. Only a live record stands in the entries the VM runs. The entry it
replaced stands there otherwise, and the record costs nothing.

The estimates are from two loops on one machine. They decide only
time, never results (rule 2), and tests turn them off
(`jit::set_earning`, `jit::set_hot_after`) so that every loop that can
have a region is compared three ways.

### Entering native code outside the dispatch loop

The census of games showed the `jit` build's interpreter running up to
6.7% more instructions than the default build's with native code off
(S51_MEDAL4, which makes a host call every seven entries). Counts per
function put all of it in `run_fast`, the function `run_fused` is
inlined into. Builds with one part changed each took it apart:

| Change to the `jit` build, native code off | S51_MEDAL4 against default |
|---|---|
| none | +6.7% |
| the fuser's weight of a chain's step as in the default build | +6.7% |
| the default build with `Value` as `#[repr(u8)]` | +0.4% |
| `enter` given a second view of the variables | +6.7% |
| `enter` marked cold | +7.3% |
| no second run of the match on the replaced entry | +5.3% |
| the `Native` arm stops the loop and does nothing else | +0.5% |

The call of `Native::enter` in an arm of the match cost every other
entry: with it, the dispatch kept `pc` and the next address in memory
(two stores and a load per entry), and the start and end of `run_fused`
grew. Nothing about the call's arguments mattered, only that it was
there.

So the call left the loop:

- `run_fused` treats `FastOp::Native` like a call: it stops before it.
  `run_fast` returns, and `run_larger`, between `run_code` and
  `run_fast`, enters the native code (`Vm::enter_native`) and calls
  `run_fast` again. Its inline part is one borrow and one test per
  return of `run_fast`; the rest is out of line.
- The entries `run_fused` runs are a copy of `Compiled::fast` kept with
  the native code (`Native::entries`), which is never changed itself. A
  live record stands in the copy; a record that goes out of use (a loop
  that failed to compile or was given up, a resume point of one) gets
  its entry back and costs nothing from then on. The VM borrows the
  copy for each `run_fast`; records change it only between two.
  `attach` makes the copy after `fuse::check`, from the entries it
  checked, each time a VM takes a program, and a record only puts
  `Native` in place of an entry's kind and the kind back. So every
  entry `run_fused` runs names the places `check` bounded, which the
  `unchecked-vars` view relies on.
- Native code that is not entered leaves the entry to `step`
  (`Entered::Declined`): a stack of another depth, a value that is not
  a number, fewer variables than the code names, scratch space in use.
  `step` costs more than the entry, so a record that declines 16 times
  stands down.
- A head whose loop is not compiled yet does not stop `run_fused` at
  every run to count it. It is *set aside*: its entry stands in the
  copy, the loop runs in the interpreter without stopping, and when the
  head is put back (at the next head, at `run_larger`'s return, or
  after as many instructions as the runs left to count would take) its
  runs are the instructions run since, divided by the instructions
  between two runs of the head. That number is measured a few times
  first, by setting the head aside for its own entry alone and taking
  the VM's count at its next run. One head is aside at a time, so a
  loop inside it counts its own runs. The count is an estimate, and it
  decides only when a loop is compiled.

What it changed, x86-64, instructions per frame against the default
build, native code off and on:

| Program | Off, before | Off, after | On, before | On, after |
|---|---|---|---|---|
| S51_MEDAL4 | +6.7% | +1.9% | +9.0% | +1.9% |
| TPERF VDEF | +6.0% | +2.2% | +5.2% | +2.2% |
| TPERF VINT | +3.8% | +1.0% | -78.6% | -77.9% |
| TPERF GARRAY | +3.6% | +1.2% | -33.3% | -32.0% |
| TPERF GLINE | +2.2% | +0.6% | -3.9% | -1.7% |
| TPERF SPMOVE | +0.6% | +0.2% | -1.0% | -0.5% |
| four array statements and `SPOFS` | +5.7% | +1.7% | -19% | -13% |

The interpreter's extra cost fell to between 0 and 2.2%. What is left is
`Value`'s fixed layout (0.4 to 0.9%) and `run_larger`'s part of each
return of `run_fast`, which shows in programs that go between fused
code and `step` several times a statement. A loop that resumes after
calls pays for the move: each entry into native code now starts and
ends a `run_fused` more, about 160 instructions on top of the 350. The
estimates of [What a region is worth](#what-a-region-is-worth) were
left as they were: with `ENTER_COST` at 500 GLINE's loop gets no
records, and it gains 1.7% of the frame with them.

### Numbers

x86-64, whole frames with the screen composed, millions of
instructions per frame over frames 120 to 160 of each scene alone. The
checksums of all four builds are equal.

| Scene | Default | `jit`, `SB_JIT=0` | Stage 3 | Stage 5 |
|---|---|---|---|---|
| SPMOVE | 77.623 | 77.744 | 77.851 | 77.274 |
| GLINE | 20.079 | 20.203 | 20.311 | 19.742 |
| GAME | 34.252 | 34.348 | 32.445 | 32.499 |

Over frames 3 to 83, VINT (1.898), VARRAY (2.249), GARRAY (9.384) and
VREAL (3.245) are within 0.03 to 0.12 of stage 3, later by the wait
before compiling.

SPMOVE's program is about 8.6 of its 77.6 million (the rest draws the
sprites), so its gain of 0.35 is 4% of the program against the default
build. GLINE gains 1.7% of the frame. GAME keeps stage 3's regions and
gains nothing from this stage: its loops of GTRI and SPOFS are given
up.

The games of the census, whole frames over each game's measured frames,
against the default build. The checksums are equal in every build.

| Game | `jit`, `SB_JIT=0` | Stage 5 | Regions |
|---|---|---|---|
| S51_MEDAL4 | +1.9% | +1.9% | 1, given up |
| NEON_DRIFTWAY | +0.2% | -0.4% | 7, 3 given up |
| SOLIDGUNNER_V | +0.3% | +0.4% | 2, 1 given up |
| OTAKA_PAC | +0.3% | +0.3% | 1, given up |
| ELE2020 | +0.0% | +0.0% | none |
| NK8_ROGUE2020 | +0.0% | -0.2% | 5 |
| FINITI | +0.2% | +0.3% | 1 |
| MAMANATSU | +0.0% | +0.2% | 1 |
| TENSMA | +0.1% | +2.8% | 1, given up |
| RYUSI | +0.1% | -0.5% | 2, 1 given up |
| MOH_MOHAN | +0.5% | -0.3% | 2, 1 given up |

No game gains more than half a percent of its frame. Their loops are
short stretches between DEF calls, GOSUBs and host commands, and most
of a frame is the commands themselves. TENSMA's 2.8% is one region of
64 entries, compiled inside the measured frames and then given up, not
a cost per frame. NEON_DRIFTWAY compiles for 105 ms in all, 85 ms of
it one region of 239 KB: on a handheld that is several frames.

Not measured yet: aarch64 and the device.

### What ends native code in the games

Counted to decide whether DEF calls and GOSUBs in native code would
reach the games: an instrumented build classed every fused entry and
single step the games ran over their measured frames. A *stretch* is
the program's instructions between two entries that end native code.
Running a stretch natively pays when it is longer than the cost of
entering (510 machine instructions) divided by what an instruction of
the program saves, taken here as three quarters of what the
interpreter spends on one in that game.

| Game | Entries with a native form | DEF calls | GOSUB, RETURN | Host commands | Other builtins | Other, `step` | Mean stretch | With DEF and GOSUB native | Pays from |
|---|---|---|---|---|---|---|---|---|---|
| S51_MEDAL4 | 90.5% | 0.0% | 0.0% | 9.5% | 0.0% | 0.0% | 9.5 | 9.5 | 16 |
| NEON_DRIFTWAY | 79.0% | 0.3% | 1.7% | 2.1% | 1.1% | 15.6% | 22.9 | 21.6 | 39 |
| SOLIDGUNNER_V | 59.0% | 30.3% | 2.3% | 3.9% | 1.4% | 3.0% | 5.9 | 11.9 | 22 |
| OTAKA_PAC | 74.8% | 8.0% | 4.5% | 9.0% | 0.0% | 3.7% | 4.2 | 7.0 | 14 |
| ELE2020 | 89.9% | 1.5% | 0.8% | 2.8% | 0.8% | 4.2% | 11.0 | 12.9 | 15 |
| NK8_ROGUE2020 | 98.8% | 0.1% | 0.1% | 0.5% | 0.1% | 0.4% | 94.7 | 105.4 | 5 |
| FINITI | 81.7% | 0.8% | 0.9% | 0.4% | 5.2% | 11.0% | 6.8 | 7.5 | 11 |
| MAMANATSU | 91.1% | 0.8% | 0.9% | 5.9% | 0.1% | 1.2% | 13.3 | 13.7 | 66 |
| TENSMA | 87.0% | 0.0% | 0.1% | 1.0% | 0.0% | 12.0% | 7.7 | 7.7 | 16 |
| RYUSI | 99.9% | 0.0% | 0.0% | 0.1% | 0.0% | 0.0% | 814.6 | 814.6 | 23 |
| MOH_MOHAN | 81.0% | 0.0% | 0.0% | 11.4% | 1.3% | 6.4% | 5.8 | 5.8 | 1 |

The shares are of the program's instructions; the stretches are in
them too.

Upper bounds on the gain, in percent of the frame's machine
instructions: every stretch long enough to pay runs natively, loops
or not, with no limit on a region's size and nothing spent compiling.

| Game | Stage 5, measured | Bound as built | DEF and GOSUB native | No call ends a region |
|---|---|---|---|---|
| S51_MEDAL4 | +1.9% | 0.0% | 0.0% | 37.4% |
| NEON_DRIFTWAY | -0.4% | 1.0% | 1.1% | 1.8% |
| SOLIDGUNNER_V | +0.4% | 0.3% | 1.4% | 4.8% |
| OTAKA_PAC | +0.3% | 0.6% | 0.8% | 4.6% |
| ELE2020 | +0.0% | 0.2% | 0.3% | 0.5% |
| NK8_ROGUE2020 | -0.2% | 2.2% | 2.2% | 2.4% |
| FINITI | +0.3% | 1.5% | 1.7% | 4.1% |
| MAMANATSU | +0.2% | 0.0% | 0.0% | 0.2% |
| TENSMA | +2.8% | 0.4% | 0.4% | 1.0% |
| RYUSI | -0.5% | 1.1% | 1.1% | 1.2% |
| MOH_MOHAN | -0.3% | 1.7% | 1.7% | 2.2% |

- DEF calls and GOSUBs in native code would not reach the games. Only
  SOLIDGUNNER_V spends much of its program in DEF calls (30%), and
  with them native its stretches double to 12 instructions, still
  half of what pays; its bound moves from 0.3% to 1.4% of the frame.
  Every other game moves by 0.3% or less.
- What ends native code in the games is the host command or builtin
  every 4 to 23 instructions of the program, at 510 machine
  instructions for leaving and entering again. The bound without that
  cost is where the room is: S51_MEDAL4 37%, three games between 4
  and 5%.
- In nine of the eleven the program is under 15% of the frame's
  instructions on a PC, where the frame includes composing the screen
  in software; the rest is drawing. No form of native code moves
  those frames by more than a few percent.

### Limits

- A call costs about 510 instructions and a view 80. Less needs another
  structure (the helper call, with its longer argument), not more
  trimming of `enter`.
- `INC M%[J]` and `DEC` push their array, so native code leaves before
  them; `A=POP(M%)`, a string argument and PRINT likewise. The loop
  resumes at the next statement if that pays.
- The `jit` build's interpreter runs more instructions than the
  default build's where native code does not apply: with `SB_JIT=0`,
  0.2% of SPMOVE's frame and 2.2% of VDEF's, after
  [the call of native code left the dispatch loop](#entering-native-code-outside-the-dispatch-loop).
- A region can take long to compile, and one that is given up soon
  after was compiled for nothing (NEON_DRIFTWAY, TENSMA above). The
  wait before compiling weighs what a region would save, not how long
  one compilation holds a frame.
- A region is at most 64 entries. A loop with calls spends them faster,
  since its arguments are entries of their own.
- A resume point is a head record: the 1,024 records per program cover
  both.
- `DEF` calls, GOSUB and ON GOSUB end native code as before. A loop
  resumes at the statement after one, by the rule above, when that
  pays; nothing was done for them beyond that.

### Checks

At the last commit of this stage's code:

- every test in the default, `jit`, and `jit` with `unchecked-vars`
  builds, and clippy in the default and `jit` builds;
- `tests/jit_random.rs` on 36,000 programs in a `release` build
  (35,675 compiled, native code ran in 28,495, and in 14,119 of the
  17,861 with arrays), and `tests/fuse_random.rs`, whose programs call
  the test host's commands and builtins in loops, on 100,000;
- AddressSanitizer (nightly `-Zsanitizer=address`, x86-64) on the unit
  tests of both crates and every integration test but the timed
  `many_loops_start_quickly`: no report;
- aarch64: `tools/build_handheld.py --rootless --jit --test`, every
  test under qemu-user, generated code included.

TPERF's checksums are equal in the default, `SB_JIT=0`, stage 3 and
stage 5 builds for each scene measured, on x86-64. Not measured on
aarch64 yet.

### What is left

Work on native code stopped after this stage, on the numbers above:
the games do not gain, and what would reach them is the structure this
stage decided against. The feature stays in the tree, off by default.
Left undone, for whoever takes it up again:

Instruction counts on aarch64 and times on the device, with a kit for
it. A limit on what one compilation may hold up a frame. For the
games, only calls made from native code would change the picture
([What ends native code in the games](#what-ends-native-code-in-the-games)),
which is the structure this stage decided against.

## Rules for work on native code

These bind every change under the `jit` feature.

### Results

1. Native code is a faster form of the fused entries and holds no
   separate rules. An operator's rules live in `ops.rs`. Native code
   handles the cases that take one machine operation per type and fails
   back to the interpreter on the rest. `sb-jit` has no knowledge of
   SmileBASIC.
2. A program cannot tell native runs from interpreted ones: the values
   match to the bit, and so do the errors, `pc` and the budget at each
   slice end. Compiling a loop, early, late or not at all, changes only
   time. A counter a program can read or a slice that ends elsewhere is a
   bug.
3. Fail closed. An entry kind the lowering does not know, a Cranelift
   error, refused memory, a cap reached, a failed guard: the interpreter
   runs the code. No `unwrap`, `expect`, indexing or arithmetic that can
   panic on values a program controls.
4. A default build stays unchanged. Each change sits behind
   `cfg(feature = "jit")`, and a default build's instruction counts on the
   benchmarks do not move.
5. Matches over `FastOp` and `Micro` kinds in the lowering name each kind
   they take. A new kind is a compile error or an explicit refusal.

### Memory safety

6. The trusted code stays small and listed: `sb-jit`'s `exec.rs`,
   `Code::run`, and the one call in `sb-core`'s `jit.rs`. A change that
   adds an `unsafe` block, or a new kind of memory access in generated
   code, adds a row to the [invariants](#memory-safety), a `// SAFETY:`
   comment naming the check behind it, and a test that feeds the VM the
   bad case (short tables, entries from another program).
7. Generated code computes addresses in one function, from a table
   pointer and a constant known when compiling, or with a bounds check
   that stays in the generated code. No access keyed by a run-time value
   goes unchecked.
8. Pages are writable or executable, not both. Code is not patched once
   it is executable. If mapping or protecting fails, the loop stays
   interpreted.
9. Nothing unwinds through native frames. Helpers called from native code
   are `extern "C"`, catch panics and return a status.
10. A program cannot make the emulator spend without bound. Regions,
    entries per region and bytes of code per program are capped, and a
    loop is compiled at most once.
11. Tests come before coverage. A new entry kind lands with its operator
    tests and inside the differential tests (unfused, fused, native, at
    each slice size). Array elements wait for the fuzzer.

### Speed

12. Measure release builds by instruction counts
    (`perf stat -e instructions:u`, and qemu's Cortex-A35 for aarch64), as
    [benchmarking.md](benchmarking.md) says. Device times count with
    instruction counts behind them. A claim in a commit body or in this
    document carries its numbers.
13. Report three builds for each change: the default build (which must
    not move), the `jit` build with `SB_JIT=0` (the feature's cost where
    it does not apply) and the `jit` build. A change that slows the second
    by more than 1% gives its reason in the commit.
14. Compiling takes the program's time. Compile loops when they are hot,
    allocate only for loops being compiled, and measure start-up with the
    rest.

### Process

15. One logical change per commit, passing fmt, clippy and the tests in
    the default, `unchecked-vars` and `jit` builds. Review comes before a
    merge to main.
16. Mark a guess. Write a limit down in the module's header and in this
    document. A measured surprise goes into this document with its
    numbers.
17. The plan's stop rules hold: stage 3 gains 10% on GAME on the device,
    or the feature stays an experiment. That rule has not been judged:
    on 2026-11-29 the work went on to stage 5 without the device run,
    which is still owed. Until it is made, the feature stays off by
    default and nothing here counts as shown on the device.

## Plan

Each stage ends with every test of CONTRIBUTING.md passing in the default,
`unchecked-vars` and `jit` builds, `--jit --test` passing under qemu, and
TPERF's checksums unchanged on both architectures. Device times follow
[benchmarking.md](benchmarking.md#measuring-on-a-handheld): a change under
about 10% counts only where the instruction counts move with it.

1. **Prototype (done).** Loops of chains and stack-free entries of numbers,
   integer FOR. Exit: the numbers in this document.
2. **A base to ship behind the option.** Compile a loop when its head has
   run some hundreds of times, not every loop at load (start-up cost
   below); one code arena per program; Windows and macOS executable
   memory; the replaced entry kept so that a region native code gives up
   on runs interpreted rather than a `step` each iteration; real FOR
   loops; counters, step and limit slots kept in registers through a
   loop and written back at its exits (the empty FOR is 44 aarch64
   instructions natively, mostly loads and stores of the three slots);
   the fuzzer. Exit: VINT and the scalar loops as measured here; no
   scene slower by more than the noise with instruction counts behind it;
   start-up under 5 ms for TPERF on the device.
3. **Array elements.** Done: INC and `ForCheck`, elements through
   helpers ([Array elements through helpers](#array-elements-through-helpers)),
   then through views, with the pure builtins of chains
   ([Array elements through views](#array-elements-through-views)).
   `Index1`, `Index2` and `StoreIndex*`, through a
   fixed layout for an array's header (dimensions, element type, data
   pointer and length) or through `extern "C"` helpers for the first
   version. VARRAY, GARRAY, SPMOVE and the sprite loops spend most of their
   steps there. Expected: VARRAY's loop at the speed of VINT's per step, so
   VARRAY 12.7 to about 4 to 5 ms (an estimate); GAME, whose interpreter is about a
   quarter of its frame and mostly reads elements into reals, 8.5 to about
   7 ms (an estimate). Exit: those, with the `need` argument extended to an array's
   length checked per access (2 instructions, kept).
4. **Pure builtins** through helpers that run the same Rust functions
   (done for the builtins of chains, with stage 3; the stack form
   `FastOp::Builtin` is left):
   VREAL (`SQR`, `SIN`), `ABS`, `MIN`, `MAX` in game loops. Expected:
   VREAL 7.1 to about 3 to 4 ms (an estimate); the helpers' calls cost more than the
   operators, so less than VINT's factor.
5. **Calls.** Built, on instruction counts alone (the stage 3 device
   run is owed; see rule 17), and the work stopped here: the feature
   stays off by default. Regions that leave for a host
   command or a builtin call and continue after it, with native forms
   of the stack entries their arguments use
   ([Regions that continue after calls](#regions-that-continue-after-calls)).
   SPMOVE, GAME's GTRI and SPOFS loops, game loops of host commands.
   DEF calls, GOSUB and ON GOSUB through the same resume points only if
   a census shows they free a clear share: a DEF call is about 300
   aarch64 instructions of frame work that stays with the interpreter.
   Measured on x86-64: a loop of four array statements and SPOFS runs
   13% fewer instructions, SPMOVE's program about 4%, GLINE's frame
   1.7%; GAME gains nothing more. The commands' own work stays, and a
   call costs about 510 instructions. No game of the census gains more
   than half a percent of its frame, and DEF calls and GOSUBs in native
   code would not change that
   ([What ends native code in the games](#what-ends-native-code-in-the-games)).

Sensible places to stop: after stage 2, if programs people run are not
the integer and real loops it covers (its gain on GAME is nil); after stage
3, which covers what games loop over; stage 5 only if game loops of calls
dominate measured projects.


## Dependencies

The crates that the `jit` feature adds, at the versions Cargo picks for Rust
1.97 (`cargo tree -e normal,build --features jit`), and the license of each
crate as its manifest gives it. None is in a default build.

| Crate | Version | License |
|---|---|---|
| cranelift-codegen, -frontend, -bforest, -bitset, -codegen-shared, -control, -entity, -assembler-x64 | 0.137.1 | Apache-2.0 WITH LLVM-exception |
| cranelift-isle, -codegen-meta, -assembler-x64-meta, -srcgen (build time only) | 0.137.1 | Apache-2.0 WITH LLVM-exception |
| regalloc2 | 0.15.2 | Apache-2.0 WITH LLVM-exception |
| target-lexicon | 0.13.6 | Apache-2.0 WITH LLVM-exception |
| wasmtime-internal-core | 50.0.1 | Apache-2.0 WITH LLVM-exception |
| gimli | 0.33.0 | MIT OR Apache-2.0 |
| hashbrown | 0.16.1, 0.17.1 | MIT OR Apache-2.0 |
| foldhash | 0.2.0 | Zlib |
| fnv | 1.0.7 | Apache-2.0 / MIT |
| bumpalo | 3.20.3 | MIT OR Apache-2.0 |
| allocator-api2 | 0.2.21 | MIT OR Apache-2.0 |
| arbitrary | 1.5.0 | MIT OR Apache-2.0 |
| indexmap | 2.14.2 | Apache-2.0 OR MIT |
| equivalent | 1.0.3 | Apache-2.0 OR MIT |
| rustc-hash | 2.1.3 | Apache-2.0 OR MIT |
| smallvec | 1.16.5 | MIT OR Apache-2.0 |
| log | 0.4.34 | MIT OR Apache-2.0 |
| libm | 0.2.16 | MIT |
| heck (build time only) | 0.5.0 | MIT OR Apache-2.0 |

All allow use in an `MIT OR Apache-2.0` project. Binaries that include
them must carry the Apache-2.0 notice; the LLVM exception waives the
attribution requirement for object code. Zlib (foldhash, hashbrown's
default hasher) asks for nothing in binaries; it forbids misrepresenting
the origin and asks that altered sources say so. Cranelift's default
features (`unwind`, `timing`) are off; `host-arch` builds only the
target's own backend. `std` still turns on gimli and, through
`cranelift-control/fuzz`, arbitrary. 0.137 needs Rust 1.97; 0.125
already needed 1.88, which held the workspace at 0.124 while its
minimum was 1.87.

## Recommendation

Go, with Cranelift, staged as above, the `jit` feature off by default and
out of every build handed to others until stage 2's fuzzing and stage 3's
array checks are in.

The gain where native code applies is far outside the device's noise: 4.4
times on VINT and 2.2 to 3.7 times on the scalar loops, against 1.1 to 1.2
times for `unchecked-vars`, the interpreter's best. The boundary with the
VM needed no redesign. It does not yet help a game: GAME's
loops read array elements and call DEFs and builtins. Stage 2 is needed
before the feature is usable at all (compile time), and stage 3 decides
whether it is worth keeping: if GAME and the sprite scenes do not gain 10%
or more on the device with arrays compiled, stop there and keep the
feature as an experiment.
