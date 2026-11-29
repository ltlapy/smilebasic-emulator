//! What the commands share to read their arguments and give their values:
//! the errors for a wrong argument, the checks that name the argument that
//! was wrong, and the pushing of values into the `out` of a command's group.

use sb_core::error::{Error, ErrorKind, Result};
use sb_core::value::Value;

use crate::graphics::text::{CONSOLE, SCREENS};
use crate::runtime::SLOTS;

pub(crate) fn illegal() -> Error {
    ErrorKind::IllegalFunctionCall.into()
}

/// No form of a command takes the arguments given: SmileBASIC 4 says
/// Wrong number of arguments, also for a command used as a function, or
/// Wrong number of OUT arguments where [`counts`] gives it for the command.
pub(crate) fn no_form() -> Error {
    ErrorKind::WrongNumberOfArguments.into()
}

/// Gives a command's one value, in the `out` its group puts values in.
#[inline]
pub(crate) fn one(out: &mut Vec<Value>, value: Value) -> Result<()> {
    out.push(value);
    Ok(())
}

/// Gives a command's values, in the `out` its group puts values in.
#[inline]
pub(crate) fn many<const N: usize>(out: &mut Vec<Value>, values: [Value; N]) -> Result<()> {
    out.extend(values);
    Ok(())
}

/// [`many`] for reals.
pub(crate) fn put_reals(out: &mut Vec<Value>, values: &[f64]) -> Result<()> {
    out.extend(values.iter().map(|&x| Value::Real(x)));
    Ok(())
}

/// [`many`] for integers.
pub(crate) fn put_ints(out: &mut Vec<Value>, values: &[i32]) -> Result<()> {
    out.extend(values.iter().map(|&n| Value::Int(n)));
    Ok(())
}

/// Gives the values of a command whose group makes a list of them.
#[inline]
pub(crate) fn give(out: &mut Vec<Value>, values: Result<Vec<Value>>) -> Result<()> {
    out.extend(values?);
    Ok(())
}

/// Runs `check` on `v`, so that an error it gives names `v` as the
/// argument that was wrong, for ENVSTAT.
pub(crate) fn checking<T>(v: &Value, check: impl FnOnce() -> Result<T>) -> Result<T> {
    check().map_err(|e| e.of_value(v))
}

pub(crate) fn screen_id(v: &Value) -> Result<usize> {
    checking(v, || {
        let id = v.to_int()?;
        usize::try_from(id)
            .ok()
            .filter(|&id| id < SCREENS)
            .ok_or_else(|| Error::with_detail(ErrorKind::OutOfRange, format!("screen {id}")))
    })
}

/// An omittable integer argument.
pub(crate) fn opt_int(v: &Value) -> Result<Option<i32>> {
    checking(v, || match v {
        Value::Default => Ok(None),
        v => v.to_int().map(Some),
    })
}

/// An optional program slot number, 0 when omitted.
pub(crate) fn slot_arg(v: Option<&Value>) -> Result<usize> {
    let slot = v.map(opt_int).transpose()?.flatten().unwrap_or(0);
    usize::try_from(slot)
        .ok()
        .filter(|&s| s < SLOTS)
        .ok_or_else(|| Error::with_detail(ErrorKind::OutOfRange, format!("slot {slot}")))
}

/// Splits an optional leading screen id off the arguments: commands take
/// either `rest` arguments or a screen id plus `rest`.
pub(crate) fn with_screen(args: &[Value], rest: usize) -> Result<(usize, &[Value])> {
    match args.len() {
        n if n == rest => Ok((CONSOLE, args)),
        n if n == rest + 1 => Ok((screen_id(&args[0])?, &args[1..])),
        _ => Err(no_form()),
    }
}
