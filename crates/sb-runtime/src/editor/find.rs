//! Finding and replacing text, and the line at the bottom where the text
//! to find, its replacement or a line number to go to is typed.

use super::{Editor, Merge, Mode, Pos};

use crate::runtime::keys;

impl Editor {
    /// Starts typing the text to find (F3, Ctrl+F) or, with `replace`, the
    /// text to replace it with (Ctrl+H). Text selected on one line becomes
    /// the text to find.
    pub fn start_find(&mut self, replace: bool) {
        self.note = None;
        if let Some((start, end)) = self.selection()
            && start.0 == end.0
        {
            self.find = self.lines[start.0][start.1..end.1].to_vec();
        }
        self.search_from = self.selection().map_or(self.pos(), |(start, _)| start);
        self.mode = if replace { Mode::Replace } else { Mode::Find };
    }

    /// Selects the next match after the cursor or, going back, before the
    /// selection, wrapping around the ends of the program. Returns whether
    /// there was one.
    pub fn find_next(&mut self, forward: bool) -> bool {
        let from = match (forward, self.selection()) {
            (false, Some((start, _))) => start,
            _ => self.pos(),
        };
        let found = self.search(from, forward, false);
        self.show_found(found)
    }

    /// The nearest match from `from`, going forward or back and wrapping
    /// around the ends; going forward with `here`, a match at `from` itself
    /// counts.
    fn search(&self, from: Pos, forward: bool, here: bool) -> Option<Pos> {
        let n = self.lines.len();
        // One more line than there are, to come back to the start of the
        // line the search began on.
        for i in 0..=n {
            let line = if forward {
                (from.0 + i) % n
            } else {
                (from.0 + n * 2 - i) % n
            };
            let cols = matches_in(&self.lines[line], &self.find);
            let hit = if forward {
                cols.into_iter().find(|&c| {
                    i > 0 && i < n
                        || if i == 0 {
                            c > from.1 || here && c == from.1
                        } else {
                            c < from.1
                        }
                })
            } else {
                cols.into_iter()
                    .rev()
                    .find(|&c| i > 0 && i < n || if i == 0 { c < from.1 } else { c > from.1 })
            };
            if let Some(col) = hit {
                return Some((line, col));
            }
        }
        None
    }

    /// Selects a match, or notes that there was none.
    fn show_found(&mut self, found: Option<Pos>) -> bool {
        match found {
            Some((line, col)) => {
                self.moved_to((line, col + self.find.len()));
                self.anchor = Some((line, col));
                self.note = None;
                true
            }
            None => {
                self.anchor = None;
                self.note = (!self.find.is_empty()).then(|| "Not found".to_string());
                false
            }
        }
    }

    /// Whether the selection is a match.
    fn on_match(&self) -> bool {
        self.selection().is_some_and(|(start, end)| {
            start.0 == end.0
                && end.1 - start.1 == self.find.len()
                && matches_in(&self.lines[start.0][start.1..end.1], &self.find) == [0]
        })
    }

    /// Replaces the selected match and finds the next (Enter in replace
    /// mode), or finds one first.
    pub fn replace_one(&mut self) {
        if self.on_match() {
            let (start, end) = self.selection().expect("on a match");
            self.begin(Merge::Alone);
            let after = self.replace(start, end, vec![self.replacement.clone()]);
            self.moved_to(after);
        }
        self.find_next(true);
    }

    /// Replaces every match in one step (Ctrl+Enter in replace mode).
    pub fn replace_all(&mut self) {
        let mut count = 0;
        self.begin(Merge::Alone);
        for line in 0..self.lines.len() {
            // From the right, so that the columns found stay correct.
            for col in matches_in(&self.lines[line], &self.find).into_iter().rev() {
                let end = (line, col + self.find.len());
                self.replace((line, col), end, vec![self.replacement.clone()]);
                count += 1;
            }
        }
        let at = self.pos();
        self.moved_to(at);
        self.note = Some(match count {
            0 => "Not found".to_string(),
            1 => "Replaced 1".to_string(),
            n => format!("Replaced {n}"),
        });
    }

    /// Handles a key while typing in the status line.
    pub(super) fn prompt_key(&mut self, code: u16) {
        self.note = None;
        let printable = !matches!(code, 0..0x20 | 0x7F);
        match (self.mode, code) {
            (_, keys::ESCAPE) => self.mode = Mode::Edit,
            (Mode::GoTo, keys::ENTER) => {
                let digits = String::from_utf16_lossy(&self.goto);
                if let Ok(line) = digits.parse::<usize>() {
                    self.moved_to((line.max(1) - 1, 0));
                }
                self.mode = Mode::Edit;
            }
            (Mode::GoTo, keys::BACKSPACE) => {
                self.goto.pop();
            }
            (Mode::GoTo, 0x30..=0x39) if self.goto.len() < 7 => self.goto.push(code),
            (Mode::GoTo, _) => {}
            (_, keys::DOWN) | (Mode::Find, keys::ENTER) => {
                self.find_next(true);
            }
            (_, keys::UP) => {
                self.find_next(false);
            }
            (Mode::Replace, keys::ENTER) => self.replace_one(),
            (Mode::Find, keys::TAB) => self.mode = Mode::Replace,
            (Mode::Replace, keys::TAB) => self.mode = Mode::Find,
            (Mode::Find, keys::BACKSPACE) => {
                self.find.pop();
                self.find_from_start();
            }
            (Mode::Replace, keys::BACKSPACE) => {
                self.replacement.pop();
            }
            (Mode::Find, c) if printable => {
                self.find.push(c);
                self.find_from_start();
            }
            (Mode::Replace, c) if printable => self.replacement.push(c),
            _ => {}
        }
    }

    /// Finds the text being typed, starting from where typing began.
    fn find_from_start(&mut self) {
        let found = self.search(self.search_from, true, true);
        if self.show_found(found) {
            return;
        }
        let from = self.search_from;
        self.moved_to(from);
    }

    /// The matches in the program, and which of them is selected (from
    /// 1), for the status line.
    pub(super) fn match_count(&self) -> (usize, Option<usize>) {
        let at = self
            .on_match()
            .then(|| self.selection().expect("on a match").0);
        let mut count = 0;
        let mut index = None;
        for (line, text) in self.lines.iter().enumerate() {
            for col in matches_in(text, &self.find) {
                count += 1;
                if at == Some((line, col)) {
                    index = Some(count);
                }
            }
        }
        (count, index)
    }
}

/// A character as searches compare it: ASCII letters in either case.
fn fold(c: u16) -> u16 {
    match c {
        0x61..=0x7A => c - 0x20,
        _ => c,
    }
}

/// The columns where `find` starts in `line`, not overlapping.
pub(super) fn matches_in(line: &[u16], find: &[u16]) -> Vec<usize> {
    let mut at = Vec::new();
    if find.is_empty() {
        return at;
    }
    let mut col = 0;
    while col + find.len() <= line.len() {
        if line[col..col + find.len()]
            .iter()
            .zip(find)
            .all(|(&a, &b)| fold(a) == fold(b))
        {
            at.push(col);
            col += find.len();
        } else {
            col += 1;
        }
    }
    at
}
