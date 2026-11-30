//! Asking the questions that file commands wait on, and taking their
//! answers. The questions themselves are in [`crate::storage::confirm`].

use super::Runtime;

use crate::storage::confirm::{
    Ask, Confirm, FileAction, FileConfirm, original_lines, project_label, unsaved_lines,
};

const HINT: [&str; 2] = ["To stop these questions, go to", "File > Settings > Files."];

impl Runtime {
    /// The question waiting for an answer, if any.
    pub fn confirmation(&self) -> Option<&Confirm> {
        self.confirm.as_ref().filter(|_| self.answer.is_none())
    }

    /// Answers the waiting question: `true` goes ahead.
    pub fn answer(&mut self, yes: bool) {
        if self.confirm.is_some() {
            self.answer = Some(yes);
        }
    }

    /// Drops a question or DIALOG whose command was stopped.
    pub fn cancel_confirm(&mut self) {
        self.confirm = None;
        self.answer = None;
        self.dialog = None;
        self.dialog_answer = None;
        self.listing_left = None;
        self.inspect_left = None;
    }

    /// Notices for the frontend to show briefly, since the last call.
    pub fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }

    /// Empties the programs in `slots` and forgets their file names, the
    /// same as NEW does once nothing is left to ask.
    pub fn new_slots(&mut self, slots: std::ops::Range<usize>) {
        for slot in slots {
            self.drop_prg_edit(slot);
            self.slots[slot].clear();
            self.slot_changes[slot] += 1;
            self.replaced_lines(slot, None);
            self.slot_names[slot].clear();
            self.slot_modified[slot] = false;
        }
    }

    /// Those of `slots` that have unsaved edits.
    pub(crate) fn unsaved_among(&self, slots: impl IntoIterator<Item = usize>) -> Vec<usize> {
        slots
            .into_iter()
            .filter(|&s| self.slot_modified[s])
            .collect()
    }

    /// The project's name as shown to the user.
    pub(crate) fn project_label(&self) -> String {
        project_label(self.storage.project()).to_string()
    }

    /// Asks `question` (built once) and waits for the answer.
    pub(crate) fn ask(&mut self, question: impl FnOnce(&mut Runtime) -> Confirm) -> Ask {
        match self.answer.take() {
            Some(yes) => {
                self.confirm = None;
                if yes { Ask::Go } else { Ask::Refused }
            }
            None => {
                if self.confirm.is_none() {
                    self.confirm = Some(question(self));
                }
                self.retry = true;
                Ask::Wait
            }
        }
    }

    /// Confirms a file command as the settings say. It always asks before
    /// it replaces slots in `replaces` that have unsaved edits, or changes
    /// one of the [`FileAction::originals`].
    pub(crate) fn confirm_file(&mut self, action: FileAction, replaces: &[usize]) -> Ask {
        let unsaved = self.unsaved_among(replaces.iter().copied());
        let originals = !action.originals.is_empty();
        let mode = if !unsaved.is_empty() || originals {
            FileConfirm::Ask
        } else if self.direct || action.in_programs {
            self.settings.file_confirm
        } else {
            FileConfirm::Silent
        };
        match mode {
            FileConfirm::Silent => Ask::Go,
            FileConfirm::Notify => {
                self.notices.push(action.notice);
                Ask::Go
            }
            FileConfirm::Ask => self.ask(|rt| {
                let mut lines = vec![action.summary, String::new()];
                lines.extend(action.details);
                if originals {
                    lines.push(String::new());
                    lines.extend(original_lines(&action.originals));
                }
                if !unsaved.is_empty() {
                    lines.push(String::new());
                    lines.extend(unsaved_lines(&unsaved));
                } else if !originals && !rt.settings.file_hint_shown {
                    rt.settings.file_hint_shown = true;
                    lines.push(String::new());
                    lines.extend(HINT.map(String::from));
                }
                // SmileBASIC 4 starts on the button that goes ahead for
                // DELETE and RENAME, and for LOAD and EXEC over unsaved
                // edits. Changing files the emulator was started with
                // starts on Cancel.
                // UNVERIFIED: that it does so for the other file commands
                // except saving.
                Confirm {
                    title: action.title,
                    lines,
                    accept: action.accept,
                    accept_first: !originals,
                }
            }),
        }
    }
}
