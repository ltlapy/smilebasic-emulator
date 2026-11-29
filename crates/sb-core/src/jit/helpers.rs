//! The functions native code calls.
//!
//! [`view`] fills the [`j::View`] of an array the first time a call of
//! native code uses it: native code then reads and writes the array's
//! elements itself. The tests in `jit.rs` check those accesses against the
//! interpreter's element functions.
//!
//! [`pure_at`], [`pure1`], [`pure2`] and [`pure3`] call a builtin that
//! `builtins::is_pure_call` names, the same Rust function `step` and the
//! fused interpreter call, on a value in a place or on numbers in the
//! form of [`j::Arg::Number`]. A builtin that fails, or gives anything but
//! a number, makes the helper return [`DECLINED`]: `step` then runs the
//! statement and raises the error.
//!
//! A panic must not unwind into native code, and an `extern "C"`
//! function aborts on one that escapes it. Each helper runs its body in
//! `catch_unwind`, keeps the panic for this thread and returns
//! [`PANICKED`]. [`run`], the only way `Native` runs code, raises it again
//! once native code has returned, so the runtime reports `Internal Error`.

use std::any::Any;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

use sb_jit as j;

use crate::builtins;
use crate::value::{ArrayData, Value};

/// The status of a helper that declined the work.
pub(super) const DECLINED: u32 = 1;
/// The status of a helper that panicked, with the panic kept.
pub(super) const PANICKED: u32 = 2;

thread_local! {
    /// The panic of a helper on this thread, until [`run`] raises it.
    static PANIC: Cell<Option<Box<dyn Any + Send>>> = const { Cell::new(None) };
}

/// Runs `code` on `ctx`, and raises again the panic of a helper it called.
///
/// # Safety
///
/// The same as for [`j::Code::run`]. The helpers the code calls must be
/// those of this module, with the arguments their lowering in `jit.rs`
/// gives them.
pub(super) unsafe fn run(code: &j::Code, ctx: &mut j::Ctx) -> u32 {
    // SAFETY: the caller's, as above.
    let status = unsafe { code.run(ctx) };
    if status == j::FAIL
        && let Some(panic) = PANIC.with(Cell::take)
    {
        std::panic::resume_unwind(panic);
    }
    status
}

/// Runs a helper's body: [`j::HELPER_OK`] if it did its work, [`DECLINED`]
/// if not, [`PANICKED`] with the panic kept if it panicked.
#[inline(always)]
fn guarded(body: impl FnOnce() -> bool) -> u32 {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(true) => j::HELPER_OK,
        Ok(false) => DECLINED,
        Err(panic) => {
            // The first panic is the one to report; native code fails at
            // the first status that is not OK, so there is no second.
            PANIC.with(|p| {
                let first = p.take().unwrap_or(panic);
                p.set(Some(first));
            });
            PANICKED
        }
    }
}

/// The view of the array in `place`, for the rest of one call of native
/// code: its data, its length as integers or reals, and its rows and
/// columns when it has two dimensions. Anything but an integer or real
/// array, and an array borrowed elsewhere, gets a view every access misses,
/// so that the interpreter does the work and raises the error.
pub(super) extern "C" fn view(_ctx: *mut j::Ctx, place: *const Value, view: *mut j::View) -> u32 {
    guarded(|| {
        // SAFETY: native code passes the address of a place of the tables,
        // which `j::Code::need` bounds and `Native::enter` checked against
        // their lengths, and a view of the call's buffer, which `enter`
        // made at least `j::Code::views` long. The tables are borrowed for
        // the call by `run_fused`'s view, native code writes nothing while
        // the helper runs, and the view is used by nothing else.
        let (place, view) = unsafe { (&*place, &mut *view) };
        *view = j::View {
            filled: view.filled,
            ..describe(place)
        };
        true
    })
}

/// The view of `value`, filled from the array's own `Vec`, so that its
/// pointer and length belong together. The pointer stays valid while the
/// `Vec` is neither resized nor dropped: within one call of native code,
/// nothing can do either (docs/performance/jit-design.md, "Memory
/// safety").
fn describe(value: &Value) -> j::View {
    let Value::Array(a) = value else {
        return j::View::EMPTY;
    };
    // A borrow held elsewhere is left to the interpreter, which raises the
    // same panic it would without native code.
    let Ok(mut a) = a.try_borrow_mut() else {
        return j::View::EMPTY;
    };
    let a = &mut *a;
    let len = a.len();
    let (rows, cols) = match *a.dims.as_slice() {
        [rows, cols] if rows.checked_mul(cols) == Some(len) => (rows as u64, cols as u64),
        _ => (0, 0),
    };
    let shape = j::View {
        rows,
        cols,
        ..j::View::EMPTY
    };
    match &mut a.data {
        ArrayData::Int(v) => j::View {
            data: v.as_mut_ptr().cast(),
            ints: v.len() as u64,
            ..shape
        },
        ArrayData::Real(v) => j::View {
            data: v.as_mut_ptr().cast(),
            reals: v.len() as u64,
            ..shape
        },
        ArrayData::Str(_) => j::View::EMPTY,
    }
}

/// The number native code passes as a tag and payload bits.
#[inline(always)]
fn number(tag: u32, bits: u64) -> Option<Value> {
    match tag {
        t if t == u32::from(super::INT_TAG) => Some(Value::Int(bits as i32)),
        t if t == u32::from(super::REAL_TAG) => Some(Value::Real(f64::from_bits(bits))),
        _ => None,
    }
}

/// Builtin `id`, a constant of the code that the lowering took from a
/// `Micro::Builtin`, on `args`: its number to `ctx.out`, or false.
#[inline(always)]
fn pure(ctx: &mut j::Ctx, id: u64, args: &[Value]) -> bool {
    let builtins::Kind::Function(f) = builtins::get(id as u16).kind else {
        return false;
    };
    let (tag, bits) = match f(args) {
        Ok(Value::Int(n)) => (super::INT_TAG, n as i64 as u64),
        Ok(Value::Real(x)) => (super::REAL_TAG, x.to_bits()),
        _ => return false,
    };
    ctx.out = j::Number {
        tag: u32::from(tag),
        bits,
    };
    true
}

/// Builtin `id` on the value in `place`, whatever its kind: `LEN` of an
/// array or a string, `ASC`, or a number.
pub(super) extern "C" fn pure_at(ctx: *mut j::Ctx, _it: u32, id: u64, place: *const Value) -> u32 {
    guarded(|| {
        // SAFETY: native code passes its own `Ctx` and the address of a
        // place of the tables, which `j::Code::need` bounds and
        // `Native::enter` checked against their lengths. The tables are
        // borrowed for the call by `run_fused`'s view, and native code
        // writes nothing while the helper runs, so a shared reference to
        // the place and the only reference to the `Ctx` are sound.
        let (ctx, place) = unsafe { (&mut *ctx, &*place) };
        pure(ctx, id, std::slice::from_ref(place))
    })
}

/// Builtin `id` on one number.
pub(super) extern "C" fn pure1(ctx: *mut j::Ctx, _it: u32, id: u64, at: u32, ab: u64) -> u32 {
    guarded(|| {
        // SAFETY: native code passes its own `Ctx`, which nothing else
        // uses while the helper runs.
        let ctx = unsafe { &mut *ctx };
        let Some(a) = number(at, ab) else {
            return false;
        };
        pure(ctx, id, &[a])
    })
}

/// Builtin `id` on two numbers.
pub(super) extern "C" fn pure2(
    ctx: *mut j::Ctx,
    _it: u32,
    id: u64,
    at: u32,
    ab: u64,
    bt: u32,
    bb: u64,
) -> u32 {
    guarded(|| {
        // SAFETY: as in `pure1`.
        let ctx = unsafe { &mut *ctx };
        let (Some(a), Some(b)) = (number(at, ab), number(bt, bb)) else {
            return false;
        };
        pure(ctx, id, &[a, b])
    })
}

/// Builtin `id` on three numbers.
#[allow(clippy::too_many_arguments)]
pub(super) extern "C" fn pure3(
    ctx: *mut j::Ctx,
    _it: u32,
    id: u64,
    at: u32,
    ab: u64,
    bt: u32,
    bb: u64,
    ct: u32,
    cb: u64,
) -> u32 {
    guarded(|| {
        // SAFETY: as in `pure1`.
        let ctx = unsafe { &mut *ctx };
        let (Some(a), Some(b), Some(c)) = (number(at, ab), number(bt, bb), number(ct, cb)) else {
            return false;
        };
        pure(ctx, id, &[a, b, c])
    })
}

/// A helper that always panics, to test that the panic reaches the caller
/// of native code and does not abort.
#[cfg(test)]
pub(super) extern "C" fn panics(_ctx: *mut j::Ctx) -> u32 {
    guarded(|| panic!("a helper's panic"))
}

/// The address of the helper that calls a pure builtin on `argc`
/// arguments, the one in a place for `in_place`.
pub(super) fn pure_address(argc: usize, in_place: bool) -> Option<usize> {
    type At = extern "C" fn(*mut j::Ctx, u32, u64, *const Value) -> u32;
    type One = extern "C" fn(*mut j::Ctx, u32, u64, u32, u64) -> u32;
    type Two = extern "C" fn(*mut j::Ctx, u32, u64, u32, u64, u32, u64) -> u32;
    type Three = extern "C" fn(*mut j::Ctx, u32, u64, u32, u64, u32, u64, u32, u64) -> u32;
    Some(match (argc, in_place) {
        (1, true) => pure_at as At as usize,
        (1, false) => pure1 as One as usize,
        (2, false) => pure2 as Two as usize,
        (3, false) => pure3 as Three as usize,
        _ => return None,
    })
}

/// The address of [`view`], the region's viewer.
pub(super) fn view_address() -> usize {
    view as extern "C" fn(*mut j::Ctx, *const Value, *mut j::View) -> u32 as usize
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::value::{Array, ElemType};

    fn ctx() -> j::Ctx {
        j::Ctx {
            tables: [std::ptr::null_mut(); 2],
            pc: 0,
            left: 0,
            out: j::Number::default(),
            views: std::ptr::null_mut(),
        }
    }

    fn array(elem: ElemType, dims: Vec<usize>) -> Rc<std::cell::RefCell<Array>> {
        Rc::new(Array::new(elem, dims).into())
    }

    /// A view points to the array's own data, with its length as integers
    /// or reals, and rows and columns for two dimensions only. A string
    /// array, a value that is not an array and an array borrowed elsewhere
    /// get the empty view. The viewer keeps `filled`.
    #[test]
    fn views_describe_integer_and_real_arrays_only() {
        let ints = array(ElemType::Int, vec![3, 4]);
        let reals = array(ElemType::Real, vec![5]);
        let cube = array(ElemType::Int, vec![2, 2, 2]);
        let strs = array(ElemType::Str, vec![2]);
        let v = describe(&Value::Array(Rc::clone(&ints)));
        let data = match &mut ints.borrow_mut().data {
            ArrayData::Int(d) => d.as_mut_ptr().cast(),
            _ => unreachable!("an integer array"),
        };
        assert_eq!(
            (v.data, v.ints, v.reals, v.rows, v.cols),
            (data, 12, 0, 3, 4)
        );
        let v = describe(&Value::Array(Rc::clone(&reals)));
        assert_eq!((v.ints, v.reals, v.rows, v.cols), (0, 5, 0, 0));
        let v = describe(&Value::Array(cube));
        assert_eq!((v.ints, v.reals, v.rows, v.cols), (8, 0, 0, 0));
        for other in [
            Value::Array(strs),
            Value::str("AB"),
            Value::Int(1),
            Value::Default,
        ] {
            assert_eq!(describe(&other), j::View::EMPTY, "{other:?}");
        }
        let held = reals.borrow();
        assert_eq!(describe(&Value::Array(Rc::clone(&reals))), j::View::EMPTY);
        drop(held);
        let mut out = j::View {
            filled: 1,
            ..j::View::EMPTY
        };
        let base = Value::Array(reals);
        assert_eq!(view(&mut ctx(), &base, &mut out), j::HELPER_OK);
        assert_eq!((out.reals, out.filled), (5, 1));
    }

    /// An array whose dimensions do not multiply to its length (which no
    /// code makes) gets no rows or columns, so two indexes miss.
    #[test]
    fn views_of_inconsistent_shapes_have_no_rows() {
        let a = array(ElemType::Int, vec![2, 3]);
        a.borrow_mut().dims = vec![4, 4];
        let v = describe(&Value::Array(a));
        assert_eq!((v.ints, v.rows, v.cols), (6, 0, 0));
    }
}
