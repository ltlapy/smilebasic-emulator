//! The emulator's own windows and dialogs, which the frontend's loop keeps
//! in [`Screens`].

use sb_runtime::machine::Machine;

use crate::colors::ColorWindow;
use crate::dialog::Dialog;
use crate::package::Package;
use crate::projects::ProjectManager;
use crate::settings_window::SettingsWindow;
use crate::shortcuts::ShortcutsWindow;
use crate::simple_ui::{GameList, PauseMenu, Welcome};
use crate::{Asking, FileDialog};

/// The emulator's own windows and dialogs. While one is open it takes the
/// input, and the program sees nothing pressed.
#[derive(Default)]
pub struct Screens {
    /// A question, which takes all input while it is open: before quitting
    /// with unsaved programs, or for a command such as LOAD.
    pub dialog: Option<(Dialog, Asking)>,
    /// Takes all input while it is open, except for a dialog over it.
    pub manager: Option<ProjectManager>,
    /// The windows of Ctrl+S and Ctrl+L.
    pub file_dialog: Option<FileDialog>,
    pub settings_window: Option<SettingsWindow>,
    pub shortcuts_window: Option<ShortcutsWindow>,
    pub color_window: Option<ColorWindow>,
    /// The Simple UI's game list and its pause menu. While open, the pause
    /// menu takes all input, and the list takes all input except what goes
    /// to a dialog.
    pub game_list: Option<GameList>,
    pub pause_menu: Option<PauseMenu>,
    /// The screen shown over the list the first time the Simple UI starts.
    /// It takes all input except what goes to a dialog.
    pub welcome: Option<Welcome>,
    /// A project package from the browser's page, while its window shows
    /// or while it runs isolated. Its window takes all input except what
    /// goes to a dialog or the welcome screen.
    pub package: Option<Package>,
}

impl Screens {
    /// Whether one of them is open now.
    pub fn any(&self) -> bool {
        self.dialog.is_some()
            || self.manager.is_some()
            || self.file_dialog.is_some()
            || self.settings_window.is_some()
            || self.shortcuts_window.is_some()
            || self.color_window.is_some()
            || self.game_list.is_some()
            || self.pause_menu.is_some()
            || self.welcome.is_some()
            || self.package_shown()
    }

    /// Shows the question that a command of the program or of DIRECT mode
    /// asks, on a display of `size`, and removes it once the machine no
    /// longer asks it. Another dialog stays.
    pub fn follow_confirmation(&mut self, machine: &Machine, size: (u32, u32)) {
        match (&self.dialog, machine.confirmation()) {
            (Some((_, Asking::Command(shown))), Some(confirm)) if shown == confirm => {}
            (None | Some((_, Asking::Command(_))), Some(confirm)) => {
                let open = Dialog::ask(confirm, size);
                self.dialog = Some((open, Asking::Command(confirm.clone())));
            }
            (Some((_, Asking::Command(_))), None) => self.dialog = None,
            _ => {}
        }
    }

    /// Whether the window of a project package shows.
    pub fn package_shown(&self) -> bool {
        self.package.as_ref().is_some_and(Package::shown)
    }

    /// Whether a project package runs on its own storage, in place of the
    /// user's.
    pub fn package_isolated(&self) -> bool {
        self.package.as_ref().is_some_and(Package::isolated)
    }

    /// Whether the menu bar, if `bar` is shown, the pause menu or the
    /// welcome screen holds the frames of a program that is `running`.
    pub fn pause(&self, bar: bool, running: bool) -> bool {
        (bar || self.pause_menu.is_some() || self.welcome.is_some()) && running
    }
}
