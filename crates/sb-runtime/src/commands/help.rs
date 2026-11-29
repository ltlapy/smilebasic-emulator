//! HELPGET and HELPINFO, which give SmileBASIC 4's in-game help
//! ([`crate::editor::help`]) to programs.

use std::cell::RefCell;
use std::rc::Rc;

use sb_core::bytecode::Want;
use sb_core::error::{Error, ErrorKind, Result};
use sb_core::value::{Array, ArrayData, ElemType, Value, new_str};

use crate::args::no_form;
use crate::editor::help::{INTRO, Lookup, Page};
use crate::runtime::{Runtime, command::Command};

/// The most values in HELPGET's array of colored runs. A real page has about a
/// thousand; only a damaged file asks for more.
const MOST_RUN_VALUES: usize = 1 << 24;
fn array(elem: ElemType, dims: Vec<usize>, data: ArrayData) -> Value {
    let mut array = Array::new(elem, dims);
    array.data = data;
    Value::Array(Rc::new(RefCell::new(array)))
}

fn string(text: &str) -> Value {
    Value::Str(new_str(text.encode_utf16().collect()))
}

/// HELPINFO's array: each page's number of lines.
fn line_counts(pages: &[Page]) -> Value {
    let counts = pages.iter().map(|p| p.lines.len() as i32).collect();
    array(ElemType::Int, vec![pages.len()], ArrayData::Int(counts))
}

impl Runtime {
    /// HELPINFO OUT: the topic at the editor's cursor, for SmileBASIC 4's
    /// own help, which runs from #SYS (`system`). Other programs get the
    /// first page's topic, as on hardware, unless the settings let them see
    /// the cursor.
    pub(crate) fn helpinfo_out(&self, system: bool) -> Vec<Value> {
        let allowed = system || self.settings.helpinfo_cursor;
        let topic = match self.help.as_ref().filter(|_| allowed).map(|h| {
            let (line, col) = &self.help_cursor;
            h.lookup(line, *col)
        }) {
            Some(Lookup::Topic(topic)) => topic,
            _ => INTRO.to_string(),
        };
        let pages = self
            .help_pages(&string(&topic))
            .map_or_else(|_| Vec::new(), |p| p.1);
        vec![string(&topic), line_counts(&pages)]
    }

    fn help_pages(&self, name: &Value) -> Result<(String, Vec<Page>)> {
        let help = self.help.as_ref().ok_or_else(|| {
            Error::with_detail(ErrorKind::IllegalFunctionCall, "no help imported")
        })?;
        let name =
            String::from_utf16_lossy(&name.clone().into_str()?.borrow()).to_ascii_uppercase();
        if !help.has(&name) {
            return Err(Error::with_detail(ErrorKind::IllegalFunctionCall, name));
        }
        let pages = help.pages(&name);
        Ok((name, pages))
    }

    /// HELPGET and HELPINFO, which SmileBASIC 4's own help viewer uses.
    pub(crate) fn help_command(
        &mut self,
        command: Command,
        args: &[Value],
        want: Want,
    ) -> Result<Vec<Value>> {
        match (command, want, args) {
            // The lines, their types, their colored runs as position,
            // length and color, and the example.
            // Checked on hardware: pages count from 0; the array of runs is
            // one run wide when no line has more.
            (Command::Helpget, Want::Outs(4), [name, page]) => {
                let (_, pages) = match self.help_pages(name) {
                    // A name the help does not have is not an error.
                    Err(e) if self.help.is_some() && e.kind == ErrorKind::IllegalFunctionCall => {
                        let none = || array(ElemType::Str, vec![0], ArrayData::Str(Vec::new()));
                        return Ok(vec![none(), none(), none(), none()]);
                    }
                    pages => pages?,
                };
                let n = page.to_int()?;
                let page = usize::try_from(n)
                    .ok()
                    .and_then(|i| pages.get(i))
                    .ok_or_else(|| {
                        Error::with_detail(ErrorKind::OutOfRange, format!("page {n}"))
                    })?;
                let rows = page.lines.len();
                let width = page
                    .lines
                    .iter()
                    .map(|l| l.spans.len())
                    .max()
                    .unwrap_or(0)
                    .max(1);
                let values = rows
                    .checked_mul(width)
                    .and_then(|cells| cells.checked_mul(3))
                    .filter(|&values| values <= MOST_RUN_VALUES)
                    .ok_or_else(|| {
                        let detail = format!("help page of {rows}x{width} runs");
                        Error::with_detail(ErrorKind::IllegalFileFormat, detail)
                    })?;
                let mut runs = vec![0.0; values];
                for (r, line) in page.lines.iter().enumerate() {
                    for k in 0..width {
                        let at = (r * width + k) * 3;
                        let run = match line.spans.get(k) {
                            // The color comes opaque (checked on hardware).
                            Some(s) => [
                                f64::from(s.pos),
                                f64::from(s.len),
                                f64::from((s.color | 0xFF00_0000) as i32),
                            ],
                            None => [-1.0, 0.0, 0.0],
                        };
                        runs[at..at + 3].copy_from_slice(&run);
                    }
                }
                let texts = page
                    .lines
                    .iter()
                    .map(|l| new_str(l.text.encode_utf16().collect()));
                Ok(vec![
                    array(ElemType::Str, vec![rows], ArrayData::Str(texts.collect())),
                    array(
                        ElemType::Int,
                        vec![rows],
                        ArrayData::Int(page.lines.iter().map(|l| l.kind as i32).collect()),
                    ),
                    array(ElemType::Real, vec![rows, width, 3], ArrayData::Real(runs)),
                    string(&page.example),
                ])
            }
            // The topic where the editor's cursor was when the program
            // started, or for a subprogram, where the cursor is now.
            (Command::Helpinfo, Want::Outs(2), []) => {
                let system = self.storage.project().eq_ignore_ascii_case("#SYS");
                Ok(self.helpinfo_out(system))
            }
            // Also as a function (checked on hardware).
            (Command::Helpinfo, Want::Outs(1) | Want::Value, [name]) => {
                let pages = match self.help_pages(name) {
                    // A name the help does not have is not an error.
                    Err(e) if self.help.is_some() && e.kind == ErrorKind::IllegalFunctionCall => {
                        Vec::new()
                    }
                    pages => pages?.1,
                };
                Ok(vec![line_counts(&pages)])
            }
            _ => Err(no_form()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::help::Help;
    use crate::editor::help::tests::{help, index_of, page_of, utf16};

    #[test]
    fn helpget_refuses_a_page_that_asks_for_too_many_runs() {
        let (index, data) = (index_of("PRINT", &[0]), page_of(5000, 5000));
        let help = Help::from_bytes(&index, data).unwrap();
        let mut rt = Runtime::for_tests(crate::font::Font::blank());
        rt.help = Some(Rc::new(help));
        let args = [Value::str("PRINT"), Value::Int(0)];
        let got = rt.help_command(Command::Helpget, &args, Want::Outs(4));
        assert_eq!(got.unwrap_err().kind, ErrorKind::IllegalFileFormat);

        let (index, data) = (index_of("PRINT", &[0]), page_of(10, 2));
        rt.help = Some(Rc::new(Help::from_bytes(&index, data).unwrap()));
        let got = rt.help_command(Command::Helpget, &args, Want::Outs(4));
        assert_eq!(got.unwrap().len(), 4);
    }

    /// TEST62: no error, and four empty arrays.
    #[test]
    fn a_name_the_help_does_not_have() {
        let (index, data) = (index_of("PRINT", &[0]), page_of(10, 2));
        let mut rt = Runtime::for_tests(crate::font::Font::blank());
        rt.help = Some(Rc::new(Help::from_bytes(&index, data).unwrap()));
        let args = [Value::str("NOSUCHNAME"), Value::Int(0)];
        let got = rt.help_command(Command::Helpget, &args, Want::Outs(4));
        assert_eq!(got.unwrap().len(), 4);
    }

    #[test]
    fn only_allowed_programs_see_the_topic_at_the_cursor() {
        let mut rt = Runtime::for_tests(crate::font::Font::blank());
        rt.help = Some(Rc::new(help()));
        rt.help_cursor = (utf16("IF A"), 4);
        let topic = |out: Vec<Value>| {
            String::from_utf16_lossy(&out[0].clone().into_str().unwrap().borrow())
        };
        assert_eq!(topic(rt.helpinfo_out(false)), INTRO);
        assert_eq!(topic(rt.helpinfo_out(true)), "IF");
        rt.settings.helpinfo_cursor = true;
        assert_eq!(topic(rt.helpinfo_out(false)), "IF");
    }

    #[test]
    fn programs_read_the_help() {
        let mut rt = Runtime::for_tests(crate::font::Font::blank());
        rt.help = Some(Rc::new(help()));
        let source = "HELPGET \"if\",0 OUT L$,T,A,E$\n\
            ?L$[0];T[0];A[0,0,0];A[0,0,1];HEX$(A[0,0,2]);E$\n\
            HELPINFO \"LEFT$\" OUT P:?LEN(P);P[0]\n\
            HELPINFO OUT N$,P:?N$;LEN(P)";
        let mut vm = sb_core::vm::Vm::new(sb_core::compile(source, &rt).unwrap());
        while vm.run(&mut rt, 100_000).unwrap() != sb_core::vm::Status::Ended {}
        let console = &rt.text[crate::graphics::text::CONSOLE];
        let row = |y| {
            let codes: Vec<u16> = (0..console.size().0)
                .map(|x| console.cell(x, y).code)
                .take_while(|&c| c != 0)
                .collect();
            String::from_utf16(&codes).unwrap()
        };
        assert_eq!(row(0), "if form134FFF39800IF 1 THEN");
        assert_eq!(row(1), "11");
        assert_eq!(row(2), "DEFAULTHELPKEY1");

        // A name the help does not have: an empty array, no error.
        let source = "HELPINFO \"PRINT\" OUT P\nLOCATE 0,3:?LEN(P)";
        let mut vm = sb_core::vm::Vm::new(sb_core::compile(source, &rt).unwrap());
        while vm.run(&mut rt, 100_000).unwrap() != sb_core::vm::Status::Ended {}
        let console = &rt.text[crate::graphics::text::CONSOLE];
        assert_eq!(console.cell(0, 3).code, u16::from(b'0'));
    }
}
