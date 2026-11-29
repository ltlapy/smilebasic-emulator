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
            // `&&` and `||` leave their value on the stack (a comparison
            // pushed, `Truthy`, a jump on the top), and SWAP goes through
            // it: stack values that native code keeps in registers.
            for body in [
                "IF A>B && B<A+1 THEN C=C+1",
                "IF A<B || B>A-1 THEN C=C+1",
                "IF A && B THEN C=C+1",
                "IF A || B THEN C=C+1",
                "C=A>0 && B:D=A || B<0",
                "SWAP A,B:C=C+A-B",
            ] {
                add(setup.clone(), body.into());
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

/// An array literal of `n` numbers made by `f`.
fn literal(n: usize, f: impl Fn(usize) -> String) -> String {
    let items: Vec<String> = (0..n).map(f).collect();
    format!("[{}]", items.join(","))
}

/// Loops over array elements of every kind native code takes: VARRAY's,
/// GARRAY's 2D store at indexes read from arrays, GAME's face loop with
/// a real stored into an integer array and INC, elements indexed by
/// elements, flat indexes of a 2D array, and the same on a DEF's own
/// variables. Each runs natively from its first NEXT to its end.
#[test]
fn array_loops_run_natively() {
    if !cfg!(feature = "jit") || cfg!(miri) {
        return;
    }
    let ry = literal(16, |k| (k & 7).to_string());
    let rx = literal(16, |k| ((k * 5) & 15).to_string());
    let rc = literal(16, |k| (k * k).to_string());
    let fa = literal(40, |k| (k & 15).to_string());
    let fb = literal(40, |k| ((k * 3) & 15).to_string());
    let fd = literal(40, |k| ((k * 7) & 15).to_string());
    let sx = literal(16, |k| format!("{}.5", k * k));
    let sy = literal(16, |k| ((k * 37) % 11).to_string());
    let sz = literal(16, |k| format!("{}.25", 300 + k));
    let bodies = [
        (
            "DIM AI%[4096],MR#[64,64]".to_string(),
            "FOR I=1 TO 300\nAI%[I AND 4095]=(AI%[(I*7) AND 4095]+I) AND 65535\n\
             MR#[I AND 63,(I>>6) AND 63]=MR#[(I>>3) AND 63,I AND 63]*0.5+0.5\nNEXT\n\
             ?AI%[7],MR#[3,1]"
                .to_string(),
        ),
        (
            format!("DIM G[8,16]\nDIM RY%[16]={ry}\nDIM RX%[16]={rx}\nDIM RC%[16]={rc}\nVAR N=64"),
            "FOR I=0 TO N-1\nJ=(I*5) AND 15\nG[RY%[J],RX%[J]]=RC%[J]\nNEXT\n?G[1,5],G[7,3]"
                .to_string(),
        ),
        (
            format!(
                "VAR NFA=40,C\nDIM FA%[40]={fa}\nDIM FB%[40]={fb}\nDIM FD%[40]={fd}\n\
                 DIM SX#[16]={sx}\nDIM SY#[16]={sy}\nDIM SZ#[16]={sz}\nDIM DEPTH%[40],ORD%[40]"
            ),
            "FOR I=0 TO NFA-1\nA=FA%[I]:B=FB%[I]:D=FD%[I]\nX0#=SX#[A]:Y0#=SY#[A]\n\
             IF (SX#[B]-X0#)*(SY#[D]-Y0#)-(SY#[B]-Y0#)*(SX#[D]-X0#)>0 THEN\n\
             DEPTH%[C]=-SZ#[A]\nORD%[C]=I\nINC C\nENDIF\nNEXT\n?C,DEPTH%[0],ORD%[1]"
                .to_string(),
        ),
        (
            format!("DIM K%[16]={rx}\nDIM R#[16]"),
            "FOR I=0 TO 99\nR#[K%[I AND 15]]=R#[K%[(I+1) AND 15]]*0.5+I\nNEXT\n?R#[0],R#[5]"
                .to_string(),
        ),
        (
            "DIM M%[4,4]".to_string(),
            "FOR I=0 TO 99\nM%[I AND 15]=M%[(I*3) AND 15]+M%[I AND 3,(I>>2) AND 3]+1\nNEXT\n?M%[2,1]"
                .to_string(),
        ),
    ];
    let mut left = Vec::new();
    for (setup, body) in &bodies {
        let arrays: Vec<&str> = (setup.lines())
            .filter_map(|l| l.strip_prefix("DIM "))
            .flat_map(|l| l.split("],"))
            .filter_map(|d| d.split('[').next())
            .collect();
        let arrays = arrays.join(",");
        let top = format!("{setup}\n{body}");
        // The same in a DEF, with the arrays in its arguments, which
        // shadow the globals.
        let in_def =
            format!("{setup}\nDEF F {arrays}\nVAR I,J,A,B,D,X0#,Y0#\n{body}\nEND\nF {arrays}");
        for source in [top, in_def] {
            let (plain, _) = run(&source, false, false);
            let (native, runs) = run(&source, true, true);
            assert_eq!(native, plain, "{source}");
            if runs != 1 {
                left.push(format!("{source}\nentered {runs} times"));
            }
        }
    }
    assert!(left.is_empty(), "{}", left.join("\n\n"));
}

/// Native code sees an array through a view that lasts one call. Between
/// calls the program changes what its variables hold: an array grown by
/// PUSH (which moves its elements), a variable that names another array
/// or a number, a DEF's local array made again on each call. Each loop
/// here enters native code many times, and prints the same as the
/// interpreter. Within a call, two names of one array see each other's
/// stores.
#[test]
fn views_last_one_call() {
    if !cfg!(feature = "jit") || cfg!(miri) {
        return;
    }
    let sources = [
        // PUSH between calls.
        "DIM A%[1]\nFOR K=1 TO 60\nN=LEN(A%)-1\nFOR I=0 TO N\nA%[I]=A%[I]+I\nNEXT\nPUSH A%,K\nNEXT\n\
         ?LEN(A%),A%[0],A%[30],A%[59]",
        // A variable that names an integer array, a real one, a shorter
        // one and a number in turn.
        "DIM P%[8],Q#[8],S%[2]\nFOR K=1 TO 40\nM=K MOD 4:Z=7\nIF M==0 THEN B=P%\n\
         IF M==1 THEN B=Q#\nIF M==2 THEN B=S%:Z=1\nIF M==3 THEN B=K\nFOR I=0 TO 7\n\
         IF M<3 THEN B[I AND Z]=B[I AND Z]+K*0.75\nNEXT\nNEXT\n\
         ?P%[3],Q#[3],S%[1]",
        // A DEF's local array, made again on each call.
        "DEF F(N)\nVAR L%[N],S\nFOR I=0 TO N-1\nL%[I]=I*N\nNEXT\nFOR I=0 TO N-1\nS=S+L%[I]\nNEXT\n\
         RETURN S\nEND\nFOR K=1 TO 50\nT=T+F(K AND 15)+1\nNEXT\n?T",
        // Two names of one array, a store between two reads.
        "DIM W[16]\nW2=W\nFOR I=0 TO 99\nJ=I AND 15\nA=W[J]\nW2[J]=A+1\nB=W[J]\nC=C+B-A\nNEXT\n\
         ?C,W[3]",
    ];
    for (k, source) in sources.iter().enumerate() {
        let (plain, _) = run(source, false, false);
        let (native, runs) = run(source, true, true);
        assert_eq!(native, plain, "{source}");
        // The last loop runs to its end in one call.
        let least = if k == 3 { 1 } else { 10 };
        assert!(runs >= least, "{source}: entered {runs} times");
    }
}

/// Loops that call pure builtins run natively from their first NEXT to
/// their end: VREAL's, ABS, MIN and MAX on integers and reals, a FOR whose
/// TO is the length of an array, LEN of a string.
#[test]
fn pure_builtin_loops_run_natively() {
    if !cfg!(feature = "jit") || cfg!(miri) {
        return;
    }
    let sources = [
        "VAR X#,Y#\nFOR I=1 TO 200\nX#=X#*0.999+I*0.25\nY#=SQR(X#)*0.01+SIN(Y#)\nNEXT\n?X#,Y#",
        "FOR I=-50 TO 50\nA=A+ABS(I)+MIN(I,3)+MAX(I*0.5,-2,1)\nB=B+ABS(I*0.5)\nNEXT\n?A,B",
        "DIM D#[40]:S$=\"ABC\"\nFOR I=0 TO LEN(D#)-1\nD#[I]=COS(I*0.1)+LEN(S$)\nNEXT\n?D#[0],D#[39]",
    ];
    let mut left = Vec::new();
    for source in sources {
        let (plain, _) = run(source, false, false);
        let (native, runs) = run(source, true, true);
        assert_eq!(native, plain, "{source}");
        if runs != 1 {
            left.push(format!("{source}\nentered {runs} times"));
        }
    }
    assert!(left.is_empty(), "{}", left.join("\n\n"));
}
