//! The cases where native code must do the work itself. The differential
//! tests pass when native code leaves everything to the interpreter, and so
//! does the operator test in `jit.rs`. This test states, for each operator
//! and kind of operand that is one machine operation, that a loop of it
//! runs in native code from its first entry to its end without leaving once.
//!
//! A loop that native code runs through is entered once. After a failure
//! the interpreter runs the statement, and the next iteration enters native
//! code again, which [`common::native_runs`] counts.

#[allow(dead_code)]
mod common;

use sb_core::host::TextHost;
use sb_core::vm::{Status, Vm};

/// What `source` prints, and how many times native code was entered.
fn run(source: &str, fused: bool, native: bool) -> (String, u64) {
    common::with_native(native, || {
        let host = TextHost::default();
        let mut program =
            sb_core::compile(source, &host).unwrap_or_else(|e| panic!("{source}: {e}"));
        if !fused {
            program.fast.clear();
        }
        let mut host = TextHost::default();
        let mut vm = Vm::new(program);
        let status = vm.run(&mut host, 10_000_000);
        assert_eq!(status.ok(), Some(Status::Ended), "{source}");
        (host.output, common::native_runs(&vm))
    })
}

/// Values of each kind, as a program sets them up. -2147483648 written
/// so is a real: the minus is an operator on 2147483648.
const INTS: &[&str] = &["7", "-3", "2147483647", "-2147483647-1", "0"];
const REALS: &[&str] = &["2.5", "-0.5", "1E300", "-0.0", NAN];
/// A NaN, made where the program runs.
const NAN: &str = "(1E308*10)-(1E308*10)";

/// `C=A op B` and its kinds, for which native code must not fail: the
/// right side as a variable and as a constant the entry carries.
const ARITH: &[&str] = &["+", "-", "*"];
const COMPARE: &[&str] = &["==", "!=", "<", "<=", ">", ">="];
const BITS: &[&str] = &["AND", "OR", "XOR", "<<", ">>", ">>>"];

/// The statements of the loop bodies, each with the values it runs on.
fn cases() -> Vec<(String, String)> {
    let mut cases = Vec::new();
    let mut add = |setup: String, body: String| cases.push((setup, body));
    let numbers: Vec<&str> = INTS.iter().chain(REALS).copied().collect();
    for a in &numbers {
        for b in &numbers {
            let setup = format!("A={a}:B={b}");
            for op in ARITH.iter().chain(COMPARE) {
                add(setup.clone(), format!("C=A {op} B"));
                if !b.contains("-1") {
                    add(setup.clone(), format!("C=A {op} {b}"));
                }
            }
            // PROTOTYPE GAP: `IF A+B THEN`, a jump on an arithmetic
            // result, has no native form yet; comparisons do.
            for op in COMPARE {
                add(setup.clone(), format!("IF A {op} B THEN C=C+1"));
            }
            // A divisor that is not zero, as a real.
            if !b.trim_start_matches('-').starts_with('0') {
                add(setup.clone(), "C=A / B".into());
            }
        }
    }
    for a in INTS {
        for b in INTS {
            let setup = format!("A={a}:B={b}");
            for op in BITS {
                add(setup.clone(), format!("C=A {op} B"));
            }
            // DIV and MOD leave 0 and -1 to the interpreter.
            if *b != "0" {
                add(setup.clone(), "C=A DIV B".into());
                add(setup.clone(), "C=A MOD B".into());
            }
        }
        for shift in ["0", "1", "31", "32", "33"] {
            add(format!("A={a}"), format!("C=A << {shift}:D=A >> {shift}"));
        }
    }
    for a in &numbers {
        let setup = format!("A={a}");
        // The truth of a value of known kind too, a hidden one made by a
        // real operation, of which a NaN is true.
        for body in [
            "C=-A",
            "C=!A",
            "C=A",
            "IF A THEN C=C+1",
            "IF !A THEN C=C+1",
            "C=!(A*1.5)",
            "C=-(A*1.5)",
        ] {
            add(setup.clone(), body.into());
        }
    }
    for a in INTS {
        add(format!("A={a}"), "C=NOT A".into());
    }
    // Suffixed variables, locals, chains of several statements, and
    // reals that grow out of the integers in the loop.
    add("K%=5:X#=0.25".into(), "K%=K%+I:X#=X#*1.5+K%".into());
    add("A=2147483600".into(), "A=A+I:B=A*3".into());
    add("A=1".into(), "IF A<100 THEN A=A*2 ELSE A=A-99".into());
    cases
}

/// The loops each statement runs in: a FOR, a WHILE, and a FOR in a DEF
/// on its locals.
fn loops(setup: &str, body: &str) -> [String; 3] {
    let show = "?A;B;C;D;K%;X#";
    [
        format!("VAR A,B,C,D,K%,X#\n{setup}\nFOR I=1 TO 40\n{body}\nNEXT\n{show}"),
        format!("VAR A,B,C,D,K%,X#,I\n{setup}\nWHILE I<40\nI=I+1\n{body}\nWEND\n{show}"),
        format!("DEF F\nVAR A,B,C,D,K%,X#,I\n{setup}\nFOR I=1 TO 40\n{body}\nNEXT\n{show}\nEND\nF"),
    ]
}

#[test]
fn native_code_runs_what_it_has_without_leaving() {
    if !cfg!(feature = "jit") || cfg!(miri) {
        return;
    }
    let mut left = Vec::new();
    let mut count = 0;
    for (setup, body) in cases() {
        for source in loops(&setup, &body) {
            count += 1;
            let (plain, _) = run(&source, false, false);
            let (native, runs) = run(&source, true, true);
            assert_eq!(native, plain, "{source}");
            if runs != 1 {
                left.push(format!("{setup} | {body}: entered {runs} times"));
            }
        }
    }
    assert!(
        left.is_empty(),
        "{} of {count} loops left native code:\n{}",
        left.len(),
        left.join("\n")
    );
}

/// A number written over an array or a string drops it, as the
/// interpreter does: native code leaves those writes to the interpreter,
/// and a write in place would leak the array, which the program cannot see
/// but its count of references shows.
#[test]
fn writes_over_arrays_drop_them() {
    for source in [
        "DIM M[2]\nB=M\nFOR I=1 TO 40\nB=I\nNEXT",
        "DIM M[2]\nB=M\nFOR I=1 TO 40\nB=A+I\nNEXT",
        "DIM M[2]\nFOR I=1 TO 40\nIF I==20 THEN B=M ELSE B=I*2\nNEXT",
        "DIM M[2]\nDEF F\nVAR B=M\nFOR I=1 TO 40\nB=I\nNEXT\nEND\nF",
    ] {
        for native in [false, true] {
            common::with_native(native, || {
                let host = TextHost::default();
                let program = sb_core::compile(source, &host).expect("compiles");
                let mut host = TextHost::default();
                let mut vm = Vm::new(program);
                let status = vm.run(&mut host, 10_000_000);
                assert_eq!(status.ok(), Some(Status::Ended), "{source}");
                let Some(sb_core::value::Value::Array(m)) = vm.global("M") else {
                    panic!("{source}: M is no array");
                };
                assert_eq!(std::rc::Rc::strong_count(m), 1, "{source}, native {native}");
            });
        }
    }
}

/// FORs whose TO is an expression end in a `ForCheck` entry, which native
/// code runs on integers and reals alike: such a loop runs natively from
/// its first NEXT to its end, whatever kinds its counter, TO and STEP have.
#[test]
fn for_loops_with_computed_limits_run_natively() {
    if !cfg!(feature = "jit") || cfg!(miri) {
        return;
    }
    let mut left = Vec::new();
    let heads = [
        "FOR I=0 TO N-1",
        "FOR I=N-1 TO 0 STEP -1",
        "FOR I=0 TO N*0.5 STEP 0.5",
        "FOR I=0 TO N-1 STEP S",
        "FOR I#=0 TO N-1",
        "FOR K%=N TO N*2",
        "FOR I=0.5 TO N+0.5",
    ];
    for n in ["40", "40.0", "-0.0+40"] {
        for s in ["1", "2.5", "-0.0+1"] {
            for head in heads {
                let source = format!("VAR N={n},S={s},C\n{head}\nC=C+1\nNEXT\n?C");
                let (plain, _) = run(&source, false, false);
                let (native, runs) = run(&source, true, true);
                assert_eq!(native, plain, "{source}");
                if runs != 1 {
                    left.push(format!("{source}: entered {runs} times"));
                }
            }
        }
    }
    assert!(left.is_empty(), "{}", left.join("\n"));
}
