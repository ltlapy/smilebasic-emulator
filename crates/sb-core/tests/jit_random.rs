//! Random loops of the kinds the `jit` feature compiles, each run three
//! ways: unfused, fused without native code, and with it. What they print,
//! their errors, where each time slice ends and every variable at that end
//! must be the same, to the bit.
//!
//! The programs aim at native code's guards rather than at the fuser: an
//! unsuffixed variable that takes a string, an array or a real on some
//! iteration, integers that overflow into reals, DIV and MOD by 0, -1 and
//! -2147483648, `/` by zero, shifts by 31 to 33 and negative counts, NaN,
//! infinities and -0 in comparisons and truth, reals beyond 32 bits in bit
//! operators, FOR with every kind of STEP and with its counter, TO or STEP
//! changed in the body or overflowing, nested loops, GOTO into and out of
//! loops, loops in DEFs, and loops that stop on an error. Array elements:
//! integer, real and string arrays of one to three dimensions, flat and
//! with too many indexes, indexes at and past the edges and not numbers,
//! reals and strings stored into each kind, a variable that names one
//! array and then another or none, arrays passed to a DEF and local to
//! one, and arrays that change size or are replaced in the loop. Pure
//! builtins on numbers of every kind, on strings and arrays, and on
//! values they refuse.
//!
//! Without the feature the test runs a few, fused against unfused. The
//! count of programs is `SB_JIT_PROGRAMS` (default [`DEFAULT`]), from the
//! seed `SB_JIT_SEED`, for long runs in release builds:
//! `SB_JIT_PROGRAMS=50000 cargo test --release --features jit --test jit_random`.

// Its host is for the other tests.
#[allow(dead_code)]
mod common;

use sb_core::host::TextHost;
use sb_core::vm::{Status, Vm};

/// xorshift64*, so that the programs are the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// Numbers at the edges of what native code takes as integers, and reals
/// that are whole, beyond 32 bits, or not numbers at all (P# infinity, Q#
/// NaN, Z# -0, set up before the loop).
const NUMBERS: &[&str] = &[
    "0",
    "1",
    "2",
    "3",
    "-1",
    "-2",
    "7",
    "31",
    "32",
    "33",
    "-31",
    "-32",
    "-33",
    "255",
    "46341",
    "65536",
    "2147483647",
    "-2147483647",
    "-2147483648",
    "2147483648",
    "-2147483649",
    "4294967296",
    "0.5",
    "-0.5",
    "1.5",
    "2.0",
    "-0.0",
    "1E300",
    "-1E300",
    "2147483647.5",
    "P#",
    "Q#",
    "Z#",
    "-P#",
    "-Q#",
    "-2147483647-1",
];

/// Variables the body reads and writes. A, B and C have no suffix and take
/// any kind; K% and L% only integers; X# only reals.
const NUMERIC: &[&str] = &["A", "B", "C", "K%", "L%", "X#", "I", "J"];
const TARGETS: &[&str] = &["A", "B", "C", "A", "B", "K%", "L%", "X#"];

const OPERATORS: &[&str] = &[
    "+", "-", "*", "+", "-", "*", "/", "DIV", "MOD", "AND", "OR", "XOR", "<<", ">>", ">>>", "==",
    "!=", "<", "<=", ">", ">=",
];

/// The arrays and the variables that name them. AI%, AR#, AS$ and KI%
/// are integer, real and string arrays of 8; M2 is [4,4] and M3 [4,4,4].
/// W and W2 name AI% and P names M2 at first, and change. In a DEF, P and
/// W are its own variables.
const BASES: &[&str] = &[
    "AI%", "AR#", "AS$", "KI%", "W", "W2", "P", "AI%", "AR#", "W",
];

/// Indexes within every array.
const INDEXES: &[&str] = &[
    "I AND 3",
    "J AND 3",
    "G AND 3",
    "0",
    "1",
    "2",
    "3",
    "K% AND 3",
    "1.999",
    "Z#",
    "0.5",
    "(G*3) MOD 4",
    "-0.5",
];

/// Indexes at and past the edges: the length, negatives, reals that
/// truncate out of range or do not, beyond 32 bits, NaN, infinity, a
/// string.
const BAD_INDEXES: &[&str] = &[
    "4",
    "8",
    "-1",
    "-2147483647-1",
    "-2147483648",
    "-0.5",
    "2147483647.5",
    "1E300",
    "Q#",
    "P#",
    "S$",
    "7.999",
];

/// Values stored into elements: reals beyond 32 bits and at their edge,
/// NaN, infinity, -0, strings.
const STORED: &[&str] = &[
    "2147483648",
    "-2147483649",
    "2147483647.5",
    "-2147483648.5",
    "1E300",
    "Q#",
    "P#",
    "Z#",
    "-0.5",
    "1.999",
    "S$",
    "\"T\"",
    "G",
];

/// What changes the arrays or the variables that name them.
const CHANGES: &[&str] = &[
    "PUSH AI%,G",
    "PUSH AR#,0.5",
    "X#=POP(AR#)",
    "K%=POP(KI%)",
    "RESIZE AI%,12",
    "RESIZE AR#,3",
    "FILL AI%,G",
    "FILL AR#,Q#",
    "W=AR#",
    "W=AI%",
    "W=AS$",
    "W=S$",
    "W=3",
    "W2=W",
    "W=M2",
    "P=AI%",
    "M=AR#",
    "AI%=KI%",
];

struct Gen<'r> {
    r: &'r mut Rng,
    /// Whether the loops read and write array elements.
    arrays: bool,
    /// Labels made so far, for GOTOs out of and into loops.
    labels: u32,
    /// Loop depth now, so that nested loops stay few.
    depth: u32,
}

impl Gen<'_> {
    fn leaf(&mut self) -> String {
        match self.r.below(11) {
            0..=4 => self.r.pick(NUMERIC).to_string(),
            5..=7 => self.r.pick(NUMBERS).to_string(),
            9 | 10 if self.arrays => self.element(),
            9 | 10 => self.r.pick(NUMERIC).to_string(),
            // The string, which native code must leave to the
            // interpreter's error or comparison.
            _ => self.r.pick(&["S$", "A", "B"]).to_string(),
        }
    }

    fn expr(&mut self, depth: u32) -> String {
        if depth >= 2 || self.r.chance(3) {
            return self.leaf();
        }
        match self.r.below(12) {
            10 | 11 => self.builtin(depth),
            0 => format!("-({})", self.expr(depth + 1)),
            1 => format!("{}({})", self.r.pick(&["NOT ", "!"]), self.expr(depth + 1)),
            2 => format!("-{}", self.r.pick(&["A", "B", "K%", "X#", "Q#", "Z#"])),
            _ => {
                let a = self.expr(depth + 1);
                let op = self.r.pick(OPERATORS);
                let b = self.expr(depth + 1);
                format!("({a}) {op} ({b})")
            }
        }
    }

    /// A pure builtin, which native code calls through a helper: on
    /// numbers of every kind, NaN and infinity among them, on a string or
    /// an array for LEN, and on values the builtin refuses.
    fn builtin(&mut self, depth: u32) -> String {
        match self.r.below(6) {
            0 => {
                let of = match self.arrays && self.r.chance(2) {
                    true => self.r.pick(BASES),
                    false => self.r.pick(&["S$", "A", "\"ABC\""]),
                };
                format!("LEN({of})")
            }
            1 => format!(
                "{}({},{})",
                self.r.pick(&["MIN", "MAX", "POW", "ATAN", "LOG"]),
                self.expr(depth + 1),
                self.expr(depth + 1)
            ),
            2 => format!(
                "{}({},{},{})",
                self.r.pick(&["MIN", "MAX"]),
                self.expr(depth + 1),
                self.leaf(),
                self.leaf()
            ),
            _ => format!(
                "{}({})",
                self.r.pick(&[
                    "ABS", "SGN", "FLOOR", "INT", "SQR", "SIN", "COS", "ROUND", "CEIL", "EXP",
                    "LOG", "ATAN", "DEG", "FLOAT", "TANH", "ASC",
                ]),
                self.expr(depth + 1)
            ),
        }
    }

    fn condition(&mut self) -> String {
        match self.r.below(7) {
            // The truth of a result of known kind: a real operation's,
            // of which a NaN is true, or an integer's.
            6 => format!(
                "{}({} {} {})",
                self.r.pick(&["", "!", "NOT "]),
                self.leaf(),
                self.r.pick(&["+", "-", "*", "/", "AND"]),
                self.r.pick(&["0.5", "1.5", "-0.0", "2", "0", "1E300"])
            ),
            // Strings compared with strings or numbers.
            5 => format!(
                "{} {} {}",
                self.r.pick(&["S$", "A", "\"S\""]),
                self.r.pick(&["==", "!=", "<", ">="]),
                self.r.pick(&["S$", "\"T\"", "B", "1"])
            ),
            // Truth of a number, a NaN or -0 among them.
            0 => self.leaf(),
            1 => format!("{}{}", self.r.pick(&["!", "NOT "]), self.leaf()),
            _ => format!(
                "{} {} {}",
                self.leaf(),
                self.r.pick(&["==", "!=", "<", "<=", ">", ">="]),
                self.leaf()
            ),
        }
    }

    /// An index: mostly within the arrays, sometimes a variable of any
    /// kind, which may be past them or not a number.
    fn index(&mut self) -> String {
        match self.r.below(12) {
            0..=10 => self.r.pick(INDEXES).to_string(),
            _ => self.r.pick(NUMERIC).to_string(),
        }
    }

    /// An array element: of each kind and shape, flat and with more
    /// indexes than dimensions, through a variable that may name another
    /// array or no array, and indexed by an element.
    fn element(&mut self) -> String {
        let shape = match self.r.below(12) {
            9 => 12,
            n => n,
        };
        self.shaped(shape, None)
    }

    /// [`Gen::element`] with one index at an edge or not a number, or two
    /// indexes on an array of one dimension, for a statement that runs on
    /// one iteration.
    fn bad_element(&mut self) -> String {
        let shape = self.r.below(13);
        let bad = self.r.pick(BAD_INDEXES);
        self.shaped(shape, Some(bad))
    }

    fn shaped(&mut self, shape: usize, bad: Option<&str>) -> String {
        let i = bad.map_or_else(|| self.index(), str::to_string);
        match shape {
            0..=5 => format!("{}[{i}]", self.r.pick(BASES)),
            6 | 7 => format!("{}[{},{i}]", self.r.pick(&["M2", "P"]), self.index()),
            8 => format!("{}[{i}]", self.r.pick(&["M2", "P", "M3"])),
            9 => format!("{}[{i},{}]", self.r.pick(BASES), self.index()),
            10 => format!("M3[{},{i},{}]", self.index(), self.index()),
            _ => format!("{}[KI%[{i}]]", self.r.pick(BASES)),
        }
    }

    /// A statement on array elements.
    fn array_statement(&mut self) -> String {
        let n = self.r.below(12);
        match self.r.below(10) {
            0 | 1 => format!("{}={}", self.element(), self.expr(1)),
            2 => format!("{}={}", self.r.pick(TARGETS), self.element()),
            3 => format!(
                "{}={} {} {}",
                self.r.pick(TARGETS),
                self.element(),
                self.r.pick(OPERATORS),
                self.element()
            ),
            4 => match self.r.below(2) {
                0 => format!("INC {}", self.element()),
                _ => format!("INC {},{}", self.element(), self.leaf()),
            },
            // Elements read and written before and after a statement's end
            // in one run of statements.
            5 => {
                let t = self.r.pick(&["A", "K%", "X#"]);
                format!(
                    "{t}={}+1:{}={t}*2:{}={}",
                    self.element(),
                    self.element(),
                    self.r.pick(TARGETS),
                    self.element()
                )
            }
            // On one iteration, the arrays change size or contents, or a
            // variable comes to name another array, a string or a number.
            6 => format!("IF G=={n} THEN {}", self.r.pick(CHANGES)),
            7 => format!("IF G=={n} THEN {}={}", self.element(), self.r.pick(STORED)),
            8 => format!("{}=LD({})", self.r.pick(TARGETS), self.leaf()),
            _ => match self.r.below(2) {
                0 => format!("IF G=={n} THEN {}={}", self.bad_element(), self.leaf()),
                _ => format!(
                    "IF G=={n} THEN {}={}",
                    self.r.pick(TARGETS),
                    self.bad_element()
                ),
            },
        }
    }

    fn assignment(&mut self) -> String {
        let to = self.r.pick(TARGETS);
        match self.r.below(8) {
            0 => format!("{to}={to}{}{}", self.r.pick(&["+", "-", "*"]), self.leaf()),
            1 => format!("{to}={}", self.leaf()),
            _ => format!("{to}={}", self.expr(0)),
        }
    }

    /// A statement of a loop's body; `counter` is the loop's own, if any.
    fn statement(&mut self, counter: Option<&str>) -> String {
        match self.r.below(40) {
            30..=39 if self.arrays => self.array_statement(),
            // Divisors and shift counts at the edges, as constants the
            // entry carries and as variables.
            24 | 25 => format!(
                "{}={} {} {}",
                self.r.pick(TARGETS),
                self.leaf(),
                self.r.pick(&["/", "DIV", "MOD", "/", "<<", ">>", ">>>"]),
                self.r.pick(&[
                    "0",
                    "Z#",
                    "-0.0",
                    "-1",
                    "-2147483647-1",
                    "L%",
                    "K%",
                    "Q#",
                    "P#",
                    "31",
                    "32",
                    "33",
                    "-1",
                    "-33",
                    "2",
                    "-2",
                ])
            ),
            // Reals beyond 32 bits into bit operators.
            26 => format!(
                "{}={} {} {}",
                self.r.pick(TARGETS),
                self.r.pick(&["X#", "A", "K%", "P#", "Q#"]),
                self.r.pick(&["AND", "OR", "XOR", "<<", ">>"]),
                self.r.pick(&[
                    "2147483648",
                    "1E300",
                    "-1E300",
                    "Q#",
                    "P#",
                    "-2147483649",
                    "1.5"
                ])
            ),
            // NaNs made from constants, which code generation may fold,
            // and negated.
            27 => format!(
                "{}={}",
                self.r.pick(TARGETS),
                self.r.pick(&[
                    "(1E300*1E300)-(1E300*1E300)",
                    "-((1E300*1E300)-(1E300*1E300))",
                    "0*(1E300*1E300)",
                    "-(0*(1E300*1E300))",
                    "(1E300*1E300)/(1E300*1E300)",
                    "P#-P#",
                    "-(P#-P#)",
                    "Z#*P#",
                    "-Z#",
                    "-(-2147483647-1)",
                    "-(0.0)",
                ])
            ),
            0..=8 => self.assignment(),
            9 | 10 => format!(
                "IF {} THEN {} ELSE {}",
                self.condition(),
                self.assignment(),
                self.assignment()
            ),
            11 => format!("IF {} THEN {}", self.condition(), self.assignment()),
            // A kind changed on one iteration only, or before every one.
            12 | 13 => format!(
                "IF G=={} THEN {}={}",
                self.r.below(12),
                self.r.pick(&["A", "B", "C"]),
                self.r
                    .pick(&["S$", "M", "\"T\"", "1.5", "Q#", "-2147483648", "K%"])
            ),
            14 => format!(
                "{}={}",
                self.r.pick(&["A", "B", "C"]),
                self.r.pick(&["S$", "M", "X#", "K%"])
            ),
            // Two writes in a statement's run, the second over a string.
            15 => format!(
                "{0}={0}+1:{1}={0}",
                self.r.pick(&["A", "K%", "X#"]),
                self.r.pick(&["B", "C", "S$"])
            ),
            // The loop's counter, TO or STEP changed in the body.
            16 => match counter {
                Some(c) => format!("{c}={c}{}{}", self.r.pick(&["+", "-", "*"]), self.leaf()),
                None => self.assignment(),
            },
            17 => format!(
                "{}={}",
                self.r.pick(&["T", "U"]),
                self.r
                    .pick(&["T-1", "U+1", "-U", "T*2", "S$", "1.5", "0", "Q#"])
            ),
            18 if self.depth < 2 => self.a_loop(),
            // Out of the loop and back into another place.
            19 => {
                self.labels += 1;
                let n = self.labels;
                format!(
                    "IF {} THEN GOTO @O{n}\nGOTO @P{n}\n@O{n}\nH=H+1\nIF H<3 THEN GOTO @P{n}\n@P{n}",
                    self.condition()
                )
            }
            20 => format!("?{}", self.expr(1)),
            _ => self.assignment(),
        }
    }

    fn body(&mut self, counter: Option<&str>) -> String {
        let n = 1 + self.r.below(4);
        let mut lines = vec!["G=G+1:IF G>N THEN BREAK".to_string()];
        lines.extend((0..n).map(|_| self.statement(counter)));
        lines.join("\n")
    }

    fn a_loop(&mut self) -> String {
        self.depth += 1;
        let counter = if self.depth == 1 { "I" } else { "J" };
        let text = match self.r.below(7) {
            0..=2 => {
                let counter = if self.r.chance(4) {
                    self.r.pick(&["K%", "X#", "A"])
                } else {
                    counter
                };
                let (from, to) = match self.r.below(6) {
                    // Overflowing past the integers' end, up or down.
                    0 => ("2147483640", "2147483647"),
                    1 => ("-2147483640", "-2147483648"),
                    2 => ("0", "T"),
                    3 => (self.r.pick(NUMBERS), self.r.pick(NUMBERS)),
                    _ => (
                        self.r.pick(&["0", "1", "-3", "U"]),
                        self.r.pick(&["9", "40", "T", "-5"]),
                    ),
                };
                let step = match self.r.below(5) {
                    0 => String::new(),
                    1 => " STEP U".to_string(),
                    _ => format!(
                        " STEP {}",
                        self.r
                            .pick(&["1", "2", "-1", "-3", "0", "0.5", "-0.5", "3", "Q#", "T"])
                    ),
                };
                let body = self.body(Some(counter));
                format!("FOR {counter}={from} TO {to}{step}\n{body}\nNEXT")
            }
            3 => format!("WHILE {}\n{}\nWEND", self.loop_test(), self.body(None)),
            4 => format!("REPEAT\n{}\nUNTIL !({})", self.body(None), self.loop_test()),
            _ => {
                self.labels += 1;
                let n = self.labels;
                let body = self.body(None);
                let body = body.replace("THEN BREAK", &format!("THEN GOTO @X{n}"));
                format!(
                    "@L{n}\n{body}\nIF {} THEN GOTO @L{n}\n@X{n}",
                    self.loop_test()
                )
            }
        };
        self.depth -= 1;
        text
    }

    /// A loop's own test, true for long enough that native code runs.
    fn loop_test(&mut self) -> String {
        match self.r.below(4) {
            0 => "G<N".to_string(),
            1 => format!(
                "G<N AND {}",
                self.r.pick(&["1", "A==A", "X#==X#", "K%>=-9"])
            ),
            2 => format!("({}) || G<N", self.condition()),
            _ => format!("G<N && ({})", self.condition()),
        }
    }
}

fn setup(r: &mut Rng) -> String {
    let mut s = String::from(
        "VAR A,B,C,K%,L%,X#,I,J,T,U,G,H,N,S$\nDIM M[3]\n\
         P#=1E308*10:Q#=P#-P#:Z#=-0.0:S$=\"S\":M[1]=4\n\
         VAR W,W2,P,AI%[8],AR#[8],AS$[8],KI%[8],M2[4,4],M3[4,4,4]\n\
         W=AI%:W2=AI%:P=M2:AS$[1]=\"E\":AR#[2]=0.25:M2[1,2]=5:M3[1,2,1]=-3\n\
         KI%[1]=3:KI%[2]=7:KI%[3]=1:KI%[6]=-1:KI%[7]=8\n",
    );
    for v in ["A", "B", "C", "K%", "L%", "X#", "T", "U"] {
        let n = r.pick(NUMBERS);
        // A real beyond the integers goes into K% as an error, which is
        // the setup's and not worth a program: keep the integers whole.
        let n = if v.ends_with('%') && !n.chars().all(|c| c.is_ascii_digit() || c == '-') {
            "3"
        } else {
            n
        };
        s += &format!("{v}={n}:");
    }
    s += &format!("N={}\n", r.pick(&["20", "60", "150"]));
    s
}

/// One program: a loop at the top level or in a DEF, then the variables;
/// and whether its loops read and write array elements.
fn program(r: &mut Rng) -> (String, bool) {
    let mut s = setup(r);
    let arrays = r.chance(2);
    let mut g = Gen {
        r,
        arrays,
        labels: 0,
        depth: 0,
    };
    let main = (0..1 + g.r.below(2))
        .map(|_| g.a_loop())
        .collect::<Vec<_>>();
    let main = main.join("\n");
    match g.r.below(5) {
        // In a DEF, with locals of the globals' names, or on the globals.
        // Its own A, P and W, an array of the caller's in P and W.
        0 => {
            s += &format!(
                "DEF F V,P\nVAR A=V,B,K%,X#,I,J,G,W=P\n{main}\n?A;B;K%;X#;I;J\nEND\nF 2,AI%\nF 1.5,M2\n"
            )
        }
        1 => s += &format!("DEF F\n{main}\nEND\nF\nG=0\nF\n"),
        _ => s += &format!("{main}\n"),
    }
    (s + "?A;B;C;K%;L%;X#;I;J;T;U;G;H\n" + LOCAL_ARRAYS, arrays)
}

/// A function with a local array, which a loop fills on each call.
const LOCAL_ARRAYS: &str = "\
DEF LD(K)
 VAR LA%[4],T%
 FOR T%=0 TO 3
  LA%[T%]=K+T%
 NEXT
 RETURN LA%[K AND 3]+LA%[3]
END
";

/// How a program is run.
#[derive(Clone, Copy, Debug)]
enum Way {
    Unfused,
    Fused,
    Native,
}

/// What can be seen of a run in slices of `budget` instructions, and how
/// often native code ran.
fn run(source: &str, budget: u32, way: Way) -> Option<(Vec<String>, u64)> {
    let go = || {
        let host = TextHost::default();
        let mut program = sb_core::compile(source, &host).ok()?;
        if let Way::Unfused = way {
            program.fast.clear();
        }
        let mut host = TextHost::default();
        let mut vm = Vm::new(program);
        let mut seen = Vec::new();
        for _ in 0..200_000 {
            let result = vm.run(&mut host, budget);
            let shown = match &result {
                Ok(status) => format!("{status:?}"),
                Err(e) => format!("{e} {:?} {} {} {:?}", e.kind, e.line, e.col, e.detail),
            };
            seen.push(format!(
                "{shown} {} {} {} {:x}",
                vm.executed(),
                vm.line(),
                vm.col(),
                common::state(&vm)
            ));
            if !matches!(result, Ok(Status::Running)) {
                seen.push(host.output);
                return Some((seen, common::native_runs(&vm)));
            }
        }
        panic!("{source}: did not end");
    };
    common::with_native(matches!(way, Way::Native), go)
}

const BUDGETS: [u32; 8] = [1, 2, 3, 5, 7, 13, 100, 1_000_000];

/// The first place two runs part, for the failure message.
fn parting(a: &[String], b: &[String]) -> String {
    let i = (0..a.len().max(b.len()))
        .find(|&i| a.get(i) != b.get(i))
        .unwrap_or(0);
    let at = |s: &[String]| s.get(i).cloned().unwrap_or_else(|| "(none)".into());
    format!("slice {i}:\n  {}\n  {}", at(a), at(b))
}

/// Runs `source` the three ways at every budget: whether it compiled, and
/// whether native code ran in it.
fn check(source: &str) -> (bool, bool) {
    let mut native = false;
    for budget in BUDGETS {
        let Some((plain, _)) = run(source, budget, Way::Unfused) else {
            return (false, false);
        };
        for way in [Way::Fused, Way::Native] {
            let (seen, runs) = run(source, budget, way).expect("compiled once");
            native |= runs > 0;
            assert!(
                seen == plain,
                "{source}\nin slices of {budget}: {way:?} against unfused, {}",
                parting(&seen, &plain)
            );
        }
    }
    (true, native)
}

/// The program under test, by number, which a thread watches: native code
/// that never gives back control would hang the test rather than fail it,
/// so a program that takes a minute is printed and the process stopped.
fn watchdog() -> std::sync::Arc<std::sync::Mutex<(u64, String)>> {
    use std::sync::{Arc, Mutex};
    let watched = Arc::new(Mutex::new((0u64, String::new())));
    let w = Arc::clone(&watched);
    // Under Miri every program takes minutes.
    if cfg!(miri) {
        return watched;
    }
    std::thread::spawn(move || {
        let mut last = u64::MAX;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
            let Ok(now) = w.lock() else { return };
            if now.0 == last {
                eprintln!("did not end in a minute:\n{}", now.1);
                std::process::abort();
            }
            last = now.0;
        }
    });
    watched
}

/// Programs a run tries: fewer without the feature, where they test only
/// the fuser, which tests/fuse_random.rs covers.
const DEFAULT: usize = if cfg!(feature = "jit") { 300 } else { 30 };

#[test]
fn random_loops_run_the_same_three_ways() {
    let count = (std::env::var("SB_JIT_PROGRAMS").ok())
        .and_then(|n| n.parse().ok())
        .unwrap_or(if cfg!(miri) { 2 } else { DEFAULT });
    let seed = (std::env::var("SB_JIT_SEED").ok())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0x4A17_0BAD_C0DE_0001u64);
    let mut r = Rng(seed | 1);
    // Programs that compiled and programs in which native code ran,
    // without array elements and with them.
    let (mut compiled, mut native) = ([0; 2], [0; 2]);
    let watched = watchdog();
    for _ in 0..count {
        let (source, arrays) = program(&mut r);
        if let Ok(mut w) = watched.lock() {
            w.0 += 1;
            w.1.clone_from(&source);
        }
        let (c, n) = check(&source);
        compiled[usize::from(arrays)] += usize::from(c);
        native[usize::from(arrays)] += usize::from(n);
    }
    println!(
        "{count} programs, {} compiled, native code ran in {}; with arrays {} and {}",
        compiled[0] + compiled[1],
        native[0] + native[1],
        compiled[1],
        native[1]
    );
    let all = compiled[0] + compiled[1];
    assert!(all * 10 >= count * 9, "{all} of {count} compiled");
    // Native code must run in most programs, or this tests nothing of it.
    if cfg!(feature = "jit") && !cfg!(miri) {
        assert!(
            native[0] * 10 >= compiled[0] * 6,
            "native code ran in {} of {}",
            native[0],
            compiled[0]
        );
        // Programs with arrays stop on an error more often, some before
        // a loop has run.
        assert!(
            native[1] * 2 >= compiled[1],
            "native code ran in {} of {} with arrays",
            native[1],
            compiled[1]
        );
    }
}
