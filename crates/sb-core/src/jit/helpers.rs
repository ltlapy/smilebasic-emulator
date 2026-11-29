//! The functions native code calls for array elements.
//!
//! Each helper is an `extern "C"` function that native code calls with a
//! pointer to its [`j::Ctx`], the address of the place that holds the
//! array, and its indexes and value as numbers in the form of
//! [`j::Arg::Number`]. It does its work with the interpreter's own
//! functions ([`element1`], [`element2`], [`set_element1`],
//! [`set_element2`]), so the rules for kinds, shapes, ranges and
//! conversions stay in `vm.rs`. Where those decline, the helper returns
//! [`DECLINED`] and native code fails the region: `step` then runs the
//! statement and raises the error.
//!
//! A panic must not unwind into native code, and an `extern "C"`
//! function aborts on one that escapes it. Each helper runs its body in
//! `catch_unwind`, keeps the panic for this thread and returns
//! [`PANICKED`]. [`run`], the only way `Native` runs code, raises it again
//! once native code has returned, so the runtime reports `Internal Error`.

// The lowering of array elements, which calls these, is the next change.
#![allow(dead_code)]

use std::any::Any;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

use sb_jit as j;

use super::{INT_TAG, REAL_TAG};
use crate::value::{Num, Value};
use crate::vm::{element1, element2, set_element1, set_element2};

/// The status of a helper whose interpreter function declined the work.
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

/// The number native code passes as a tag and payload bits.
#[inline(always)]
fn number(tag: u32, bits: u64) -> Option<Value> {
    match tag {
        t if t == u32::from(INT_TAG) => Some(Value::Int(bits as i32)),
        t if t == u32::from(REAL_TAG) => Some(Value::Real(f64::from_bits(bits))),
        _ => None,
    }
}

/// A number in the form native code reads back from [`j::Ctx::out`].
#[inline(always)]
fn out(n: Num) -> j::Number {
    match n {
        Num::Int(n) => j::Number {
            tag: u32::from(INT_TAG),
            bits: n as i64 as u64,
        },
        Num::Real(x) => j::Number {
            tag: u32::from(REAL_TAG),
            bits: x.to_bits(),
        },
    }
}

/// `base[i]`, the same as `Micro::Index1` and `FastOp::Index1Store`, to
/// `ctx.out`.
pub(super) extern "C" fn index1(ctx: *mut j::Ctx, base: *const Value, it: u32, ib: u64) -> u32 {
    guarded(|| {
        // SAFETY: native code passes its own `Ctx` and the address of a
        // place of the tables, which `j::Code::need` bounds and
        // `Native::enter` checked against their lengths. The tables are
        // borrowed for the call by `run_fused`'s view, and native code
        // writes nothing while the helper runs, so a shared reference to
        // the place and the only reference to the `Ctx` are sound.
        let (ctx, base) = unsafe { (&mut *ctx, &*base) };
        let Some(i) = number(it, ib) else {
            return false;
        };
        element1(base, &i).map(|n| ctx.out = out(n)).is_some()
    })
}

/// `base[i,j]`, the same as `Micro::Index2`, to `ctx.out`.
pub(super) extern "C" fn index2(
    ctx: *mut j::Ctx,
    base: *const Value,
    it: u32,
    ib: u64,
    jt: u32,
    jb: u64,
) -> u32 {
    guarded(|| {
        // SAFETY: as in `index1`.
        let (ctx, base) = unsafe { (&mut *ctx, &*base) };
        let (Some(i), Some(j)) = (number(it, ib), number(jt, jb)) else {
            return false;
        };
        element2(base, &i, &j).map(|n| ctx.out = out(n)).is_some()
    })
}

/// `base[i]=value`, the same as `Micro::StoreIndex1`.
pub(super) extern "C" fn store1(
    _ctx: *mut j::Ctx,
    base: *const Value,
    it: u32,
    ib: u64,
    vt: u32,
    vb: u64,
) -> u32 {
    guarded(|| {
        // SAFETY: as in `index1`. The array is written through its
        // `RefCell`, not through the place.
        let base = unsafe { &*base };
        let (Some(i), Some(value)) = (number(it, ib), number(vt, vb)) else {
            return false;
        };
        set_element1(base, &i, &value)
    })
}

/// `base[i,j]=value`, the same as `Micro::StoreIndex2`.
#[allow(clippy::too_many_arguments)]
pub(super) extern "C" fn store2(
    _ctx: *mut j::Ctx,
    base: *const Value,
    it: u32,
    ib: u64,
    jt: u32,
    jb: u64,
    vt: u32,
    vb: u64,
) -> u32 {
    guarded(|| {
        // SAFETY: as in `store1`.
        let base = unsafe { &*base };
        let (Some(i), Some(j), Some(value)) = (number(it, ib), number(jt, jb), number(vt, vb))
        else {
            return false;
        };
        set_element2(base, &i, &j, &value)
    })
}

/// A helper that always panics, to test that the panic reaches the caller
/// of native code and does not abort.
#[cfg(test)]
pub(super) extern "C" fn panics(_ctx: *mut j::Ctx) -> u32 {
    guarded(|| panic!("a helper's panic"))
}

/// The helpers' addresses, which the lowering puts in `j::Step::Call`.
pub(super) fn index1_address() -> usize {
    index1 as extern "C" fn(*mut j::Ctx, *const Value, u32, u64) -> u32 as usize
}

pub(super) fn index2_address() -> usize {
    index2 as extern "C" fn(*mut j::Ctx, *const Value, u32, u64, u32, u64) -> u32 as usize
}

pub(super) fn store1_address() -> usize {
    store1 as extern "C" fn(*mut j::Ctx, *const Value, u32, u64, u32, u64) -> u32 as usize
}

pub(super) fn store2_address() -> usize {
    type Store2 = extern "C" fn(*mut j::Ctx, *const Value, u32, u64, u32, u64, u32, u64) -> u32;
    store2 as Store2 as usize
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
        }
    }

    /// A helper whose array is borrowed elsewhere panics in the
    /// interpreter's function; the helper returns PANICKED and keeps the
    /// panic for `run`, instead of unwinding into native code.
    #[test]
    fn a_helper_that_panics_keeps_the_panic() {
        let array = Rc::new(std::cell::RefCell::new(Array::new(ElemType::Int, vec![4])));
        let base = Value::Array(Rc::clone(&array));
        let held = array.borrow_mut();
        let mut c = ctx();
        let one = u32::from(INT_TAG);
        let read = index1(&mut c, &base, one, 1);
        let written = store1(&mut c, &base, one, 1, one, 5);
        drop(held);
        assert_eq!((read, written), (PANICKED, PANICKED));
        assert!(PANIC.with(Cell::take).is_some());
        assert_eq!(index1(&mut c, &base, one, 1), j::HELPER_OK);
        assert!(PANIC.with(Cell::take).is_none());
    }

    /// Each helper does what its interpreter function does, on integers
    /// and reals in and out of range, on arrays of each kind and shape.
    #[test]
    fn helpers_do_what_the_interpreter_does() {
        let arrays = [
            (ElemType::Int, vec![6]),
            (ElemType::Real, vec![2, 3]),
            (ElemType::Str, vec![6]),
        ];
        let numbers = [
            Value::Int(0),
            Value::Int(1),
            Value::Int(5),
            Value::Int(6),
            Value::Int(-1),
            Value::Real(1.75),
            Value::Real(-0.5),
            Value::Real(2147483647.5),
            Value::Real(f64::NAN),
        ];
        let words = |v: &Value| match *v {
            Value::Int(n) => (u32::from(INT_TAG), n as i64 as u64),
            Value::Real(x) => (u32::from(REAL_TAG), x.to_bits()),
            _ => unreachable!("numbers only"),
        };
        let fresh = |elem: ElemType, dims: &Vec<usize>| {
            let mut a = Array::new(elem, dims.clone());
            if let crate::value::ArrayData::Int(v) = &mut a.data {
                v.iter_mut()
                    .enumerate()
                    .for_each(|(k, e)| *e = k as i32 * 3);
            }
            Value::Array(Rc::new(a.into()))
        };
        let read = |c: &j::Ctx, status: u32| {
            (status == j::HELPER_OK).then(|| match c.out.tag {
                t if t == u32::from(INT_TAG) => Value::Int(c.out.bits as i32),
                _ => Value::Real(f64::from_bits(c.out.bits)),
            })
        };
        let bits = |v: Option<Value>| match v {
            Some(Value::Int(n)) => Some((1, n as u32 as u64)),
            Some(Value::Real(x)) => Some((2, x.to_bits())),
            _ => None,
        };
        for (elem, dims) in &arrays {
            let base = fresh(*elem, dims);
            for i in &numbers {
                let (it, ib) = words(i);
                let mut c = ctx();
                let status = index1(&mut c, &base, it, ib);
                let got = read(&c, status);
                assert_eq!(bits(got), bits(element1(&base, i).map(Value::from)));
                for jx in &numbers {
                    let (jt, jb) = words(jx);
                    let mut c = ctx();
                    let status = index2(&mut c, &base, it, ib, jt, jb);
                    let got = read(&c, status);
                    let want = element2(&base, i, jx).map(Value::from);
                    assert_eq!(bits(got), bits(want), "{elem:?} [{i:?},{jx:?}]");
                    // Stores, of `jx` as the value.
                    let (mine, theirs) = (fresh(*elem, dims), fresh(*elem, dims));
                    let done = store1(&mut c, &mine, it, ib, jt, jb) == j::HELPER_OK;
                    assert_eq!(done, set_element1(&theirs, i, jx));
                    assert_eq!(format!("{mine:?}"), format!("{theirs:?}"));
                    let (mine, theirs) = (fresh(*elem, dims), fresh(*elem, dims));
                    let done = store2(&mut c, &mine, it, ib, jt, jb, jt, jb) == j::HELPER_OK;
                    assert_eq!(done, set_element2(&theirs, i, jx, jx));
                    assert_eq!(format!("{mine:?}"), format!("{theirs:?}"));
                }
            }
        }
    }

    /// A tag that is not a number's declines.
    #[test]
    fn helpers_decline_what_is_not_a_number() {
        let base = Value::Array(Rc::new(Array::new(ElemType::Real, vec![4]).into()));
        let mut c = ctx();
        assert_eq!(index1(&mut c, &base, 3, 0), DECLINED);
        assert_eq!(store1(&mut c, &base, u32::from(INT_TAG), 0, 0, 0), DECLINED);
        assert_eq!(c.out, j::Number::default());
    }
}
