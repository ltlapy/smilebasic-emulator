//! The commands that read the controllers, mouse, touch and keyboard
//! ([`crate::input`]): BUTTON, BREPEAT, STICK, CONTROLLER, XCTRLSTYLE,
//! ACCEL, GYROA, GYROV, GYROSYNC, MOUSE, MBUTTON, TOUCH, KEYBOARD, KEY and
//! PUSHKEY.

use sb_core::bytecode::Want;
use sb_core::error::{Error, ErrorKind, Result};
use sb_core::value::{Value, new_str};

use crate::args::{checking, give, no_form, one, opt_int, put_ints, put_reals};
use crate::input::{Condition, PADS};
use crate::runtime::{Runtime, command::Command};

/// Touches TOUCH can ask for; only the mouse's left button touches.
const TOUCHES: i32 = 10;
/// The most characters KEY keeps. KEY ignores a longer string, while
/// PUSHKEY fails with String is too long (checked on hardware).
const KEY_LENGTH: usize = 256;
const PUSHKEY_LENGTH: usize = 63;
/// The highest code PUSHKEY takes.
const PUSHKEY_CODES: u32 = 0x10FFF;

fn int(v: &Value) -> Result<i32> {
    v.to_int()
}

pub(crate) fn out_of_range(what: &str, n: i32) -> Error {
    Error::with_detail(ErrorKind::OutOfRange, format!("{what} {n}"))
}

pub(crate) fn in_range(what: &str, v: &Value, range: std::ops::RangeInclusive<i32>) -> Result<i32> {
    checking(v, || {
        let n = int(v)?;
        if range.contains(&n) {
            Ok(n)
        } else {
            Err(out_of_range(what, n))
        }
    })
}

/// An omittable argument in `range`, `default` when omitted.
fn opt_in_range(
    what: &str,
    v: Option<&Value>,
    range: std::ops::RangeInclusive<i32>,
    default: i32,
) -> Result<i32> {
    match v {
        None | Some(Value::Default) => Ok(default),
        Some(v) => in_range(what, v, range),
    }
}

fn pad_id(v: &Value) -> Result<usize> {
    in_range("controller", v, 0..=PADS as i32).map(|n| n as usize)
}

/// ACCEL and the gyroscope take controllers 1 to 4 and sensors 0 and 1.
fn sensor_args(args: &[Value]) -> Result<()> {
    in_range("controller", &args[0], 1..=PADS as i32)?;
    opt_in_range("sensor", args.get(1), 0..=1, 0)?;
    Ok(())
}

fn condition(v: Option<&Value>) -> Result<i32> {
    opt_in_range("function", v, 0..=3, 0)
}

pub(crate) fn reals(values: &[f64]) -> Vec<Value> {
    values.iter().map(|&x| Value::Real(x)).collect()
}

pub(crate) fn ints(values: &[i32]) -> Vec<Value> {
    values.iter().map(|&n| Value::Int(n)).collect()
}

fn flag(b: bool) -> Value {
    Value::Int(i32::from(b))
}

/// XCTRLSTYLE's controllers, style and the numbers after them, checked in
/// SmileBASIC 4's order: two arguments, four or five for styles 0 to 3 and
/// for Toy-Con on one controller, six or seven for Toy-Con on two.
fn xctrlstyle_args(args: &[Value]) -> Result<(i32, i32, Vec<i32>)> {
    let flag = |a: &Value| Ok(opt_int(a)?.unwrap_or(0));
    let toycon = |i: usize| in_range("Toy-Con type", &args[i], 0..=10);
    let bad_toycon = |i: usize| Err(Error::new(ErrorKind::IllegalToyConType).of_arg(i));
    // Types 3, 4 and 7 to 10 take the same type again for the other hand;
    // 0 and 6 take 0, 1, 2 or 5.
    let alone = |t: i32| matches!(t, 3 | 4 | 7..=10);
    let leads = |t: i32| matches!(t, 0 | 6);
    let follows = |t: i32| matches!(t, 0 | 1 | 2 | 5);
    if args.len() >= 6 {
        let max = checking(&args[0], || match int(&args[0])? {
            2 => Ok(2),
            n => Err(out_of_range("controllers", n)),
        })?;
        let style = in_range("style", &args[1], 100..=100)?;
        let t = [toycon(2)?, toycon(3)?, toycon(4)?, toycon(5)?];
        let mut flags = t.to_vec();
        if let Some(a) = args.get(6) {
            flags.push(flag(a)?);
        }
        if t == [0; 4] {
            return bad_toycon(5);
        }
        // Types 3, 4 and 7 to 10 are refused for the first controller
        // here, though the manual allows them. The error names the second
        // type of the first controller.
        if alone(t[0]) {
            return bad_toycon(3);
        }
        if !alone(t[0]) && !leads(t[0]) {
            return bad_toycon(2);
        }
        if leads(t[0]) && !follows(t[1]) {
            return bad_toycon(3);
        }
        if alone(t[2]) && t[3] != t[2] || leads(t[2]) && !follows(t[3]) {
            return bad_toycon(5);
        }
        if !alone(t[2]) && !leads(t[2]) {
            return bad_toycon(4);
        }
        return Ok((max, style, flags));
    }
    let max = in_range("controllers", &args[0], 1..=4)?;
    let style = int(&args[1])?;
    let wrong_style = || Err(out_of_range("style", style).of_arg(1));
    let too_many = || Err(out_of_range("controllers", max).of_arg(0));
    let flags = match (args.len(), style) {
        (2, 0..=3) => Vec::new(),
        (_, 0..=3) => {
            let flags = args[2..].iter().map(flag).collect::<Result<Vec<_>>>()?;
            // The IR Motion Camera needs style 1 and at most two
            // controllers.
            if flags[1] != 0 && style != 1 {
                return Err(Error::new(ErrorKind::IllegalControlStyleForIrCamera).of_arg(1));
            }
            flags
        }
        (4 | 5, 100) => {
            if max != 1 {
                return too_many();
            }
            let t = [toycon(2)?, toycon(3)?];
            let mut flags = t.to_vec();
            if let Some(a) = args.get(4) {
                flags.push(flag(a)?);
            }
            if t == [0, 0] {
                return bad_toycon(3);
            }
            if alone(t[0]) && t[1] != t[0] || leads(t[0]) && !follows(t[1]) {
                return bad_toycon(3);
            }
            if !alone(t[0]) && !leads(t[0]) {
                return bad_toycon(2);
            }
            flags
        }
        _ => return wrong_style(),
    };
    // Styles 0 and 1 take one or two controllers, 2 and 3 two or more.
    let fits = match style {
        0 | 1 | 100 => max <= 2,
        _ => max >= 2,
    };
    if !fits {
        return too_many();
    }
    Ok((max, style, flags))
}

fn text(v: &Value) -> Result<Vec<u16>> {
    checking(v, || Ok(v.clone().into_str()?.borrow().clone()))
}

impl Runtime {
    pub(crate) fn input_command(
        &mut self,
        command: Command,
        args: &[Value],
        want: Want,
        out: &mut Vec<Value>,
    ) -> Result<()> {
        let input = &mut self.input;
        input.polled = true;
        input.read = true;
        if matches!(command, Command::Button | Command::Stick) {
            input.buttons_read = true;
        }
        match (command, want, args.len()) {
            (Command::Button, Want::Value, 1..=3) => {
                let pad = pad_id(&args[0])?;
                let button = opt_in_range("button", args.get(1), -1..=16, -1)?;
                let bits = input.buttons(pad, condition(args.get(2))?);
                one(
                    out,
                    Value::Int(match button {
                        -1 => bits as i32,
                        id => (bits >> id & 1) as i32,
                    }),
                )
            }
            (Command::Brepeat, Want::Outs(0), 3) => {
                let id = in_range("button", &args[0], 0..=16)? as usize;
                // A start of 0 is taken as 1.
                let start = in_range("start", &args[1], 0..=i32::MAX)?.max(1);
                let interval = in_range("interval", &args[2], 0..=i32::MAX)?;
                input.repeat[id] = (start as u32, interval as u32);
                Ok(())
            }
            (Command::Brepeat, Want::Outs(2), 1) => {
                let id = in_range("button", &args[0], 0..=16)? as usize;
                let (start, interval) = input.repeat[id];
                put_ints(out, &[start as i32, interval as i32])
            }
            (Command::Stick, Want::Outs(2), 1..=2) => {
                let pad = pad_id(&args[0])?;
                let stick = opt_in_range("stick", args.get(1), 0..=1, 0)? as usize;
                let (x, y) = match pad {
                    0 => input.now.stick(stick),
                    n => input.now.pads[n - 1].sticks[stick],
                };
                put_reals(out, &[x, y])
            }
            (Command::Controller, Want::Value | Want::Outs(1 | 3 | 5), 1) => {
                let pad = pad_id(&args[0])?;
                // The default controller is a Pro Controller without colors.
                // Gamepads count as Pro Controllers, and the keyboard alone
                // as handheld.
                let kind = match pad {
                    0 => 2,
                    1 if !input.now.pads[0].gamepad => 1,
                    n if input.now.pads[n - 1].connected => 2,
                    _ => 0,
                };
                // UNVERIFIED: the colors of handheld.
                let colors = match (pad, kind) {
                    (0, _) | (_, 0) => [0, 0, 0, 0],
                    (_, 1) => [0xFF82_8282_u32, 0xFF0F_0F0F, 0xFF00_0000, 0xFF00_0000],
                    _ => [0xFF23_2323_u32, 0xFFA0_A0A0, 0xFF00_0000, 0xFF00_0000],
                };
                let mut values = vec![Value::Int(kind)];
                values.extend(colors.map(|c| Value::Int(c as i32)));
                values.truncate(want.count());
                give(out, Ok(values))
            }
            (Command::Xctrlstyle, Want::Outs(0), 1) => {
                in_range("style", &args[0], 0..=0)?;
                input.style = (1, 0);
                input.ir_allowed = false;
                input.toycons = [0; 4];
                self.result = 1;
                Ok(())
            }
            (Command::Xctrlstyle, Want::Outs(0), 2 | 4..=7) => {
                let (max, style, flags) = xctrlstyle_args(args)?;
                // The connection screen has nothing to ask: all controllers
                // that exist are connected.
                input.style = (max, style);
                input.ir_allowed = style != 100 && flags.get(1).is_some_and(|&f| f != 0);
                input.toycons = [0; 4];
                if style == 100 {
                    // Two types for controller 1 or four for both, then
                    // the connection screen's flag.
                    let n = if flags.len() >= 4 {
                        4
                    } else {
                        flags.len().min(2)
                    };
                    input.toycons[..n].copy_from_slice(&flags[..n]);
                }
                self.result = 1;
                Ok(())
            }
            (Command::Xctrlstyle, Want::Outs(2), 0) => {
                put_ints(out, &[input.style.0, input.style.1])
            }
            // No motion sensors: everything reads as still.
            (Command::Accel | Command::Gyroa | Command::Gyrov, Want::Outs(3), 1..=2) => {
                sensor_args(args)?;
                put_reals(out, &[0.0, 0.0, 0.0])
            }
            (Command::Gyrosync, Want::Outs(0), 1..=2) => {
                sensor_args(args)?;
                Ok(())
            }
            (Command::Mouse, Want::Outs(2 | 3), 0..=1) => {
                let lcd = opt_in_range("flag", args.first(), 0..=1, 0)? == 1;
                let m = &input.now.mouse;
                let (x, y) = if lcd { m.display } else { (m.x, m.y) };
                // MOUSE counts 120 per notch.
                let values = [x, y, m.wheel.wrapping_mul(120)];
                put_ints(out, &values[..want.count()])
            }
            (Command::Mouse, Want::Outs(0), 2..=3) => {
                let (x, y) = (int(&args[0])?, int(&args[1])?);
                let lcd = opt_in_range("flag", args.get(2), 0..=1, 0)? == 1;
                // The pointer stays on the screen, or on the display.
                let (w, h) = match lcd {
                    true => (1280, 720),
                    false => (self.mode.width as i32, self.mode.height as i32),
                };
                let (x, y) = (x.clamp(0, w - 1), y.clamp(0, h - 1));
                // The pointer stays where it is; the program sees it moved
                // until it moves again.
                for m in [&mut input.live.mouse, &mut input.now.mouse] {
                    if lcd {
                        m.display = (x, y);
                    } else {
                        (m.x, m.y) = (x, y);
                    }
                }
                Ok(())
            }
            (Command::Mbutton, Want::Value, 0..=2) => {
                let (now, before) = (input.now.mouse.buttons, input.before.mouse.buttons);
                if args.is_empty() {
                    return one(out, Value::Int(now as i32));
                }
                let id = in_range("button", &args[0], 0..=4)?;
                let bits = match condition(args.get(1))? {
                    Condition::HELD => now,
                    Condition::REPEAT => 0,
                    Condition::PRESSED => now & !before,
                    _ => !now & before,
                };
                one(out, Value::Int((bits >> id & 1) as i32))
            }
            (Command::Touch, Want::Outs(3 | 4), 0..=2) => {
                let id = opt_in_range("touch", args.first(), 0..=TOUCHES - 1, 0)?;
                let lcd = opt_in_range("flag", args.get(1), 0..=1, 0)? == 1;
                let m = &input.now.mouse;
                let time = match (id, lcd) {
                    (0, true) => input.touch.0,
                    (0, false) => input.touch.1,
                    _ => 0,
                };
                let (x, y) = if lcd { m.display } else { (m.x, m.y) };
                // UNVERIFIED: what a mouse's touch area should be.
                let values = [time as i32, x, y, 1];
                put_ints(out, &values[..want.count()])
            }
            (Command::Keyboard, Want::Value | Want::Outs(2), 1..=2) => {
                let usage = in_range("scan code", &args[0], 0..=255)? as u8;
                input.keys_read.key(usage);
                let (now, before) = (input.now.key(usage), input.before.key(usage));
                let result = match condition(args.get(1))? {
                    Condition::HELD => now,
                    Condition::REPEAT => false,
                    Condition::PRESSED => now && !before,
                    _ => !now && before,
                };
                let values = [flag(result), Value::Int(input.now.modifiers as i32)];
                out.extend(values.into_iter().take(want.count()));
                Ok(())
            }
            (Command::Key, Want::Outs(0), 2) => {
                let n = in_range("key", &args[0], 1..=5)?;
                let s = text(&args[1])?;
                if s.len() <= KEY_LENGTH {
                    input.function_keys[n as usize - 1] = s;
                }
                Ok(())
            }
            (Command::Key, Want::Value, 1) => {
                let n = in_range("key", &args[0], 1..=5)?;
                let s = input.function_keys[n as usize - 1].clone();
                one(out, Value::Str(new_str(s)))
            }
            // PUSHKEY holds the program for one frame, until the keys have
            // been passed on.
            (Command::Pushkey, Want::Outs(0), 1) if self.frame_wait_over() => Ok(()),
            (Command::Pushkey, Want::Outs(0), 1) => {
                self.pushkey(&args[0])?;
                self.hold_for_a_frame();
                Ok(())
            }
            _ => Err(no_form()),
        }
    }

    /// PUSHKEY's keys: a number is one key's code, a character or one of
    /// [`crate::keys::codes`].
    pub(crate) fn pushkey(&mut self, keys: &Value) -> Result<()> {
        if !matches!(keys, Value::Str(_)) {
            let code = keys.to_int()? as u32;
            if code > PUSHKEY_CODES {
                // The error names the argument.
                return Err(out_of_range("key code", code as i32).of_value(keys));
            }
            self.push_code(code);
            return Ok(());
        }
        let s = match keys {
            Value::Str(s) => s.borrow(),
            _ => unreachable!("checked above"),
        };
        if s.len() > PUSHKEY_LENGTH {
            let detail = format!("{} characters", s.len());
            // Named as (PUSHKEY:1) (TEST60).
            return Err(Error::with_detail(ErrorKind::StringTooLong, detail).of_value(keys));
        }
        for &c in s.iter() {
            self.push_code(u32::from(c));
        }
        Ok(())
    }
}
