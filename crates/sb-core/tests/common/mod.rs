//! A host that defines a few commands, standing in for the runtime's
//! commands, so that tests see host calls made fused and one instruction at
//! a time the same way.

use sb_core::bytecode::{Compiled, Want};
use sb_core::error::{Error, ErrorKind, Result};
use sb_core::fuse::FastOp;
use sb_core::host::{Exec, Host, TextHost};
use sb_core::value::{ArrayData, Value};
use sb_core::vm::Vm;

/// The number of times native code ran in the running program of `vm`: 0
/// without the `jit` feature.
#[allow(dead_code)]
pub fn native_runs(vm: &Vm) -> u64 {
    #[cfg(feature = "jit")]
    return vm.program().native.runs();
    #[cfg(not(feature = "jit"))]
    {
        let _ = vm;
        0
    }
}

/// The number of entries after calls where native code can be entered
/// again in the running program of `vm`: 0 without the `jit` feature.
#[allow(dead_code)]
pub fn native_resumes(vm: &Vm) -> usize {
    #[cfg(feature = "jit")]
    return vm.program().native.resumes();
    #[cfg(not(feature = "jit"))]
    {
        let _ = vm;
        0
    }
}

/// How many of `vm`'s running program's loops have been compiled: 0
/// without the `jit` feature.
#[allow(dead_code)]
pub fn native_regions(vm: &Vm) -> usize {
    #[cfg(feature = "jit")]
    return vm.program().native.regions();
    #[cfg(not(feature = "jit"))]
    {
        let _ = vm;
        0
    }
}

thread_local! {
    /// How many runs make a loop hot in [`with_native`], set by
    /// [`hot_after`].
    static HOT_AFTER: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
}

/// Sets how many times a loop runs before it is compiled, with the `jit`
/// feature, for the VMs this thread makes after: 1, the start, compiles a
/// loop on its first run.
#[allow(dead_code)]
pub fn hot_after(runs: u32) {
    HOT_AFTER.with(|h| h.set(runs));
    #[cfg(feature = "jit")]
    sb_core::jit::set_hot_after(runs);
    #[cfg(feature = "jit")]
    sb_core::jit::set_earning(false);
}

/// Runs `f` with native code made (`on`) or not for the programs VMs take
/// meanwhile, EXEC's too, compiled after as many runs as [`hot_after`]
/// said. Without the `jit` feature it just runs `f`.
#[allow(dead_code)]
pub fn with_native<T>(on: bool, f: impl FnOnce() -> T) -> T {
    #[cfg(feature = "jit")]
    {
        // Back on afterwards, even when `f` panics, for the next test on
        // this thread.
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                sb_core::jit::set_enabled(true);
            }
        }
        let _restore = Restore;
        sb_core::jit::set_hot_after(HOT_AFTER.with(std::cell::Cell::get));
        // Every loop that can have native code gets it and keeps it,
        // however little it saves: the tests compare what it does.
        sb_core::jit::set_earning(false);
        sb_core::jit::set_enabled(on);
        f()
    }
    #[cfg(not(feature = "jit"))]
    {
        let _ = on;
        f()
    }
}

/// Runs `f` fused without native code and with it, and, with the `jit`
/// feature, checks that both see the same: the third way of the
/// differential tests, beside the unfused run the caller compares with.
#[allow(dead_code)]
pub fn both_ways<T: PartialEq + std::fmt::Debug>(what: &str, f: impl Fn() -> T) -> T {
    if !cfg!(feature = "jit") {
        return f();
    }
    let plain = with_native(false, &f);
    let native = with_native(true, &f);
    assert_eq!(
        native, plain,
        "{what}: native code against fused without it"
    );
    native
}

/// Every variable a program can see at this moment, reals by their bits so
/// that a NaN's sign or a -0 counts: the globals and each DEF call's
/// locals of the outermost DEF calls, folded into one number. An array
/// counts with its shape and every element.
#[allow(dead_code)]
pub fn state(vm: &Vm) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // A string's length and ends: strings grow to millions of characters
    // in some programs, and native code never writes them.
    fn add_str(s: &sb_core::value::StrRef, h: &mut impl Hasher) {
        let s = s.borrow();
        let ends = (s.iter().take(32)).chain(s.iter().rev().take(32));
        (s.len(), ends.collect::<Vec<_>>()).hash(h);
    }
    let mut add = |name: &str, v: &Value| {
        name.hash(&mut h);
        match v {
            Value::Int(n) => (1u8, *n).hash(&mut h),
            Value::Real(x) => (2u8, x.to_bits()).hash(&mut h),
            Value::Str(s) => {
                3u8.hash(&mut h);
                add_str(s, &mut h);
            }
            Value::Array(a) => {
                let a = a.borrow();
                (4u8, &a.dims, a.len()).hash(&mut h);
                match &a.data {
                    ArrayData::Int(v) => v.hash(&mut h),
                    ArrayData::Real(v) => v.iter().for_each(|x| x.to_bits().hash(&mut h)),
                    ArrayData::Str(v) => v.iter().for_each(|s| add_str(s, &mut h)),
                }
            }
            Value::Default => 0u8.hash(&mut h),
        }
    };
    for (name, v) in vm.globals() {
        add(&name, &v);
    }
    // The outermost DEF calls only: a walk of every call at each slice's
    // end would take most of the run in deep recursion.
    for frame in 0..4 {
        for (name, v) in vm.frame_locals(frame) {
            add(&name, &v);
        }
    }
    h.finish()
}

/// The commands, by id:
///
/// - `PUT a,b,...` prints its numbers; a string is a Type mismatch, a
///   negative number Out of range.
/// - `GET()` gives a count that goes up by one with each call, and `GET N`
///   adds N to it; as `GET OUT X` it gives the count too.
/// - `PAIR A OUT B,C` gives A+1 and A*2.
/// - `HOLD` waits a frame on every other call, like a confirmation dialog.
/// - `BAD()` gives no value, which the VM refuses.
/// - `NOTE$()` gives a new string each call.
///
/// `EXEC n` runs `slots[n]`.
#[derive(Debug, Default)]
pub struct CmdHost {
    pub text: TextHost,
    pub count: i32,
    pub held: bool,
    pub slots: Vec<String>,
    retry: bool,
}

const NAMES: &[&str] = &["PUT", "GET", "PAIR", "HOLD", "BAD", "NOTE$"];

fn number(v: &Value) -> Result<f64> {
    match v {
        Value::Int(n) => Ok(f64::from(*n)),
        Value::Real(x) => Ok(*x),
        _ => Err(Error::new(ErrorKind::TypeMismatch).of_value(v)),
    }
}

impl Host for CmdHost {
    fn lookup(&self, name: &str) -> Option<u32> {
        NAMES.iter().position(|n| *n == name).map(|i| i as u32)
    }

    fn call(&mut self, id: u32, args: &[Value], want: Want) -> Result<Vec<Value>> {
        let wrong = || Error::new(ErrorKind::WrongNumberOfArguments).of_command(NAMES[id as usize]);
        match (id, want, args.len()) {
            (0, Want::Outs(0), _) => {
                let mut line = String::new();
                for a in args {
                    let n = number(a)?;
                    if n < 0.0 {
                        return Err(Error::new(ErrorKind::OutOfRange).of_value(a));
                    }
                    line += &format!("{n} ");
                }
                self.text.output += &format!("PUT {line}\n");
                Ok(vec![])
            }
            (1, Want::Value | Want::Outs(1), 0) => {
                self.count += 1;
                Ok(vec![Value::Int(self.count)])
            }
            (1, Want::Outs(0), 1) => {
                self.count += number(&args[0])? as i32;
                Ok(vec![])
            }
            (2, Want::Outs(2), 1) => {
                let a = number(&args[0])?;
                Ok(vec![Value::Real(a + 1.0), Value::Real(a * 2.0)])
            }
            (3, Want::Outs(0), 0) => {
                self.held = !self.held;
                self.retry = self.held;
                if !self.held {
                    self.text.output += "HELD\n";
                }
                Ok(vec![])
            }
            (4, Want::Value, 0) => Ok(vec![]),
            (5, Want::Value, 0) => {
                self.count += 1;
                Ok(vec![Value::Str(sb_core::value::new_str(
                    format!("N{}", self.count).encode_utf16().collect(),
                ))])
            }
            _ => Err(wrong()),
        }
    }

    fn exec_source(&mut self, file: Option<&[u16]>, slot: i32) -> Result<Exec> {
        match (
            file,
            usize::try_from(slot).ok().and_then(|s| self.slots.get(s)),
        ) {
            (None, Some(source)) => Ok(Exec::Run(source.clone())),
            _ => Err(ErrorKind::IllegalFunctionCall.into()),
        }
    }

    fn retry(&mut self) -> bool {
        std::mem::take(&mut self.retry)
    }

    fn print(&mut self, screen: Option<i32>, text: &[u16]) -> Result<()> {
        self.text.print(screen, text)
    }

    fn print_tab(&mut self, screen: Option<i32>) -> Result<()> {
        self.text.print_tab(screen)
    }

    fn print_newline(&mut self, screen: Option<i32>) -> Result<()> {
        self.text.print_newline(screen)
    }

    fn input_start(&mut self) -> Result<()> {
        self.text.input_start()
    }

    fn input_poll(&mut self) -> Result<Option<Vec<u16>>> {
        self.text.input_poll()
    }
}

/// Checks each entry's [`sb_core::fuse::Fast::need`] against the locals that
/// its operation and chain name. They are found separately from the fuser's
/// own list: in the `Debug` output, where a local is a `Var` of 0x8000 or
/// more. The VM reads the places of an entry unchecked once it has compared
/// this need with the variables of the running DEF.
#[allow(dead_code)]
pub fn check_needs(program: &Compiled, source: &str) {
    for (pc, f) in program.fast.iter().enumerate() {
        let mut text = format!("{:?}", f.op);
        if let FastOp::Chain { first, count, .. } | FastOp::CallChain { first, count, .. } = f.op {
            for m in &program.micro[first as usize..][..usize::from(count)] {
                text += &format!("{m:?}");
            }
        }
        let need = (text.split("Var(").skip(1))
            .filter_map(|t| t.split(')').next()?.parse::<u32>().ok())
            .filter(|&v| v >= 0x8000)
            .map(|v| v - 0x8000 + 1)
            .max()
            .unwrap_or(0);
        assert_eq!(u32::from(f.need), need, "{source}\nat {pc}: {text}");
    }
}
