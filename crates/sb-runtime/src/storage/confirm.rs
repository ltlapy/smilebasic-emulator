//! Questions that commands wait on, and the notices shown instead of them.
//! SmileBASIC 4 asks before every file read and write, except a LOAD in a
//! running program. The emulator lets that be turned into a notice or
//! silenced, but always asks before unsaved edits are lost. The
//! [`crate::Runtime`] methods that ask them and take the answers are in
//! `runtime/confirm.rs`.

/// The confirmation setting for file commands typed in DIRECT mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileConfirm {
    /// Ask first, the same as SmileBASIC 4 does.
    #[default]
    Ask,
    /// Go ahead and show a notice.
    Notify,
    Silent,
}

/// A question a command waits on; the frontend shows it and calls
/// [`crate::Runtime::answer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirm {
    pub title: String,
    pub lines: Vec<String>,
    /// The label of the button that goes ahead.
    pub accept: &'static str,
    /// Whether the button that goes ahead is chosen at first, as on
    /// SmileBASIC 4's file questions. Otherwise Cancel is.
    pub accept_first: bool,
}

/// The state of a question.
pub(crate) enum Ask {
    /// No question was needed, or the user agreed.
    Go,
    Refused,
    /// No answer yet; the command runs again next frame.
    Wait,
}

/// The action a file command is about to take, for its question or notice.
pub(crate) struct FileAction {
    pub title: String,
    /// One sentence saying what happens.
    pub summary: String,
    /// The project and file lines.
    pub details: Vec<String>,
    pub accept: &'static str,
    /// The one line shown when notifying instead of asking.
    pub notice: String,
    /// Whether it also asks in a running program. On SmileBASIC 4, LOAD
    /// there asks only when it would replace unsaved edits.
    pub in_programs: bool,
    /// Files in the folder a program was run from that the command would
    /// replace, delete or rename, by their names on disk. Only files there
    /// from the start and not yet changed are listed (see
    /// [`crate::storage::Storage::original`]). Any of them makes the command
    /// ask, regardless of the setting.
    pub originals: Vec<String>,
}

/// Warns that `slots` have unsaved changes that will be lost.
pub fn unsaved_lines(slots: &[usize]) -> Vec<String> {
    let names: Vec<String> = slots.iter().map(usize::to_string).collect();
    let first = match slots {
        [slot] => format!("Slot {slot} has unsaved changes,"),
        _ => format!("Slots {} have unsaved changes,", names.join(", ")),
    };
    vec![first, "which will be lost.".to_string()]
}

/// NEW's question before it erases `slot`, or every slot, where `unsaved`
/// of them have unsaved changes.
pub fn erase_confirm(slot: Option<usize>, unsaved: &[usize]) -> Confirm {
    let summary = match slot {
        None => "Erase the programs in all slots.".to_string(),
        Some(slot) => format!("Erase the program in slot {slot}."),
    };
    let mut lines = vec![summary, String::new()];
    lines.extend(unsaved_lines(unsaved));
    Confirm {
        title: "Erase programs".to_string(),
        lines,
        accept: "Discard",
        accept_first: false,
    }
}

/// Says that `files`, which existed before the emulator started, will change.
pub fn original_lines(files: &[String]) -> Vec<String> {
    let first = match files {
        [file] => format!("This changes the original file {file}"),
        _ => format!("This changes the original files {}", files.join(", ")),
    };
    vec![first, "in the folder the program was run from.".to_string()]
}

/// Before switching from project `old` to `new` with `unsaved` slots.
pub fn switch_lines(new: &str, old: &str, unsaved: &[usize]) -> Vec<String> {
    let names: Vec<String> = unsaved.iter().map(usize::to_string).collect();
    vec![
        format!("Switch to project {new}."),
        String::new(),
        format!("Unsaved changes in slot {}", names.join(", ")),
        format!("are not saved in project {old}."),
    ]
}

/// A project's name as shown to the user: the workspace is `[WORKSPACE]`,
/// as on SmileBASIC 4.
pub fn project_label(name: &str) -> &str {
    match name {
        "" => "[WORKSPACE]",
        name => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsaved_lines_name_the_slots() {
        assert_eq!(
            unsaved_lines(&[0]),
            ["Slot 0 has unsaved changes,", "which will be lost."]
        );
        assert_eq!(
            unsaved_lines(&[1, 3])[0],
            "Slots 1, 3 have unsaved changes,"
        );
    }

    #[test]
    fn original_lines_name_the_files() {
        let one = original_lines(&["HGLIB.PRG.txt".to_string()]);
        assert_eq!(one[0], "This changes the original file HGLIB.PRG.txt");
        let two = original_lines(&["A".to_string(), "B".to_string()]);
        assert_eq!(two[0], "This changes the original files A, B");
    }
}
