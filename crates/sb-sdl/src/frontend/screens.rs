//! The emulator's own windows and dialogs, which the frontend's loop keeps
//! in [`Screens`], and the order in which they get an event ([`Kind`]).

use sb_runtime::machine::Machine;

use crate::ui::dialog::Dialog;
use crate::windows::colors::ColorWindow;
use crate::windows::licenses::LicensesWindow;
use crate::windows::package::Package;
use crate::windows::projects::ProjectManager;
use crate::windows::settings_window::SettingsWindow;
use crate::windows::shortcuts::ShortcutsWindow;
use crate::windows::simple_ui::{game_list::GameList, pause_menu::PauseMenu, welcome::Welcome};
use crate::{Asking, windows::file_dialogs::FileDialog};

/// Each of the emulator's own screens, declared in the order in which the
/// open ones get an event: the first open one takes it, and nothing below
/// it sees the event. [`Kind::ORDER`] lists them in the same order.
///
/// The loop offers an event to them in three groups ([`Group`]), with its
/// own handling of the event between the groups. The Simple UI's hotkeys
/// come before all of them, and the program, DIRECT mode and the editor
/// after all of them. The drawing has its own order, in `draw::Ui::draw`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Licenses,
    PauseMenu,
    Dialog,
    Welcome,
    Package,
    GameList,
    Manager,
    FileDialog,
    Shortcuts,
    Settings,
    Colors,
}

/// Where in its handling of an event the loop offers it to a group of the
/// screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    /// Right after the Simple UI's hotkeys, before the wait for a press
    /// after a program's error and the pointer's own handling.
    First,
    /// Before a program's DIALOG, the help beside the editor and the
    /// debugger.
    OverProgram,
    /// After those, before the program, DIRECT mode and the editor.
    Last,
}

/// The UI that a screen belongs to. Switching between the desktop and the
/// Simple UI closes the screens of the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Belongs {
    Both,
    /// It needs a keyboard or a mouse.
    Desktop,
    SimpleUi,
}

impl Kind {
    /// Every kind, in the order the open ones get an event.
    pub const ORDER: [Kind; 11] = [
        Kind::Licenses,
        Kind::PauseMenu,
        Kind::Dialog,
        Kind::Welcome,
        Kind::Package,
        Kind::GameList,
        Kind::Manager,
        Kind::FileDialog,
        Kind::Shortcuts,
        Kind::Settings,
        Kind::Colors,
    ];

    pub fn group(self) -> Group {
        match self {
            Kind::Licenses | Kind::PauseMenu => Group::First,
            Kind::Dialog | Kind::Welcome | Kind::Package => Group::OverProgram,
            Kind::GameList
            | Kind::Manager
            | Kind::FileDialog
            | Kind::Shortcuts
            | Kind::Settings
            | Kind::Colors => Group::Last,
        }
    }

    /// Whether it dims the screens behind it, like a program's DIALOG. The
    /// colors window leaves the editor behind it bright, to show its
    /// colors.
    fn dims(self) -> bool {
        match self {
            Kind::Dialog | Kind::Manager | Kind::PauseMenu | Kind::Package => true,
            Kind::Licenses
            | Kind::Welcome
            | Kind::GameList
            | Kind::FileDialog
            | Kind::Shortcuts
            | Kind::Settings
            | Kind::Colors => false,
        }
    }

    /// Whether it holds the frames of a program that runs.
    fn pauses(self) -> bool {
        match self {
            Kind::PauseMenu | Kind::Welcome => true,
            Kind::Licenses
            | Kind::Dialog
            | Kind::Package
            | Kind::GameList
            | Kind::Manager
            | Kind::FileDialog
            | Kind::Shortcuts
            | Kind::Settings
            | Kind::Colors => false,
        }
    }

    pub fn belongs(self) -> Belongs {
        match self {
            Kind::Licenses | Kind::Dialog | Kind::Package => Belongs::Both,
            Kind::Manager | Kind::FileDialog | Kind::Shortcuts | Kind::Settings | Kind::Colors => {
                Belongs::Desktop
            }
            Kind::PauseMenu | Kind::Welcome | Kind::GameList => Belongs::SimpleUi,
        }
    }
}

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
    /// The licenses, over every other screen. It takes all input while it
    /// is open.
    pub licenses: Option<LicensesWindow>,
}

impl Screens {
    /// Whether the screen of `kind` is open now.
    pub fn is_open(&self, kind: Kind) -> bool {
        // Every field is named, so that a new one does not build until it
        // has a kind.
        let Screens {
            dialog,
            manager,
            file_dialog,
            settings_window,
            shortcuts_window,
            color_window,
            game_list,
            pause_menu,
            welcome,
            package,
            licenses,
        } = self;
        match kind {
            Kind::Licenses => licenses.is_some(),
            Kind::PauseMenu => pause_menu.is_some(),
            Kind::Dialog => dialog.is_some(),
            Kind::Welcome => welcome.is_some(),
            // A package that runs isolated has no window.
            Kind::Package => package.as_ref().is_some_and(Package::shown),
            Kind::GameList => game_list.is_some(),
            Kind::Manager => manager.is_some(),
            Kind::FileDialog => file_dialog.is_some(),
            Kind::Shortcuts => shortcuts_window.is_some(),
            Kind::Settings => settings_window.is_some(),
            Kind::Colors => color_window.is_some(),
        }
    }

    /// Closes the screen of `kind`.
    fn close(&mut self, kind: Kind) {
        match kind {
            Kind::Licenses => self.licenses = None,
            Kind::PauseMenu => self.pause_menu = None,
            Kind::Dialog => self.dialog = None,
            Kind::Welcome => self.welcome = None,
            Kind::Package => self.package = None,
            Kind::GameList => self.game_list = None,
            Kind::Manager => self.manager = None,
            Kind::FileDialog => self.file_dialog = None,
            Kind::Shortcuts => self.shortcuts_window = None,
            Kind::Settings => self.settings_window = None,
            Kind::Colors => self.color_window = None,
        }
    }

    /// Whether one of them is open now.
    pub fn any(&self) -> bool {
        Kind::ORDER.into_iter().any(|kind| self.is_open(kind))
    }

    /// The open screen of `group` that takes an event offered to the
    /// group, if one is open.
    pub fn taking(&self, group: Group) -> Option<Kind> {
        (Kind::ORDER.into_iter()).find(|&kind| kind.group() == group && self.is_open(kind))
    }

    /// Whether an open screen dims the screens behind it.
    pub fn dims(&self) -> bool {
        (Kind::ORDER.into_iter()).any(|kind| kind.dims() && self.is_open(kind))
    }

    /// Closes the screens that belong to `ui`.
    pub fn close_all(&mut self, ui: Belongs) {
        for kind in Kind::ORDER.into_iter().filter(|kind| kind.belongs() == ui) {
            self.close(kind);
        }
    }

    /// Lays out the screens that follow the display's size for a display
    /// of `size`.
    pub fn set_size(&mut self, size: (u32, u32)) {
        for kind in Kind::ORDER {
            match kind {
                Kind::Licenses => {
                    if let Some(open) = &mut self.licenses {
                        open.set_size(size);
                    }
                }
                Kind::PauseMenu => {
                    if let Some(open) = &mut self.pause_menu {
                        open.set_size(size);
                    }
                }
                Kind::Dialog => {
                    if let Some((open, _)) = &mut self.dialog {
                        open.set_size(size);
                    }
                }
                Kind::Welcome => {
                    if let Some(open) = &mut self.welcome {
                        open.set_size(size);
                    }
                }
                Kind::GameList => {
                    if let Some(open) = &mut self.game_list {
                        open.set_size(size);
                    }
                }
                // The package takes the size once an iteration (see
                // `Package::follow`).
                Kind::Package => {}
                // The desktop's display does not change its size.
                Kind::Manager
                | Kind::FileDialog
                | Kind::Shortcuts
                | Kind::Settings
                | Kind::Colors => {}
            }
        }
    }

    /// The screen that the pad's repeat follows (see
    /// [`crate::input_screen`]).
    pub fn input_screen(&self) -> usize {
        crate::input_screen(
            self.licenses.is_some(),
            self.pause_menu.is_some(),
            self.dialog.is_some(),
            self.manager.as_ref().map(ProjectManager::mode_id),
            self.game_list.as_ref().map(GameList::mode_id),
        )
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
        self.is_open(Kind::Package)
    }

    /// Whether a project package runs on its own storage, in place of the
    /// user's.
    pub fn package_isolated(&self) -> bool {
        self.package.as_ref().is_some_and(Package::isolated)
    }

    /// Whether the menu bar, if `bar` is shown, or a screen that pauses
    /// holds the frames of a program that is `running`.
    pub fn pause(&self, bar: bool, running: bool) -> bool {
        let pausing = (Kind::ORDER.into_iter()).any(|kind| kind.pauses() && self.is_open(kind));
        (bar || pausing) && running
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::simple_ui::pause_menu::MenuSettings;

    const SIZE: (u32, u32) = (1280, 720);

    #[test]
    fn the_order_lists_every_kind_once_with_its_groups_in_turn() {
        for (i, kind) in Kind::ORDER.into_iter().enumerate() {
            assert_eq!(Kind::ORDER.iter().position(|&k| k == kind), Some(i));
        }
        assert!(Kind::ORDER.is_sorted_by_key(|kind| kind.group()));
        assert_eq!(Kind::ORDER[0].group(), Group::First);
        assert_eq!(Kind::ORDER[Kind::ORDER.len() - 1], Kind::Colors);
    }

    #[test]
    fn the_first_open_screen_of_a_group_takes_the_event() {
        let mut screens = Screens::default();
        assert!(!screens.any() && !screens.dims());
        assert_eq!(screens.taking(Group::OverProgram), None);
        screens.color_window = Some(ColorWindow::new(SIZE));
        assert!(screens.any() && !screens.dims());
        assert_eq!(screens.taking(Group::OverProgram), None);
        assert_eq!(screens.taking(Group::Last), Some(Kind::Colors));
        screens.welcome = Some(Welcome::new(SIZE));
        assert_eq!(screens.taking(Group::OverProgram), Some(Kind::Welcome));
        assert!(screens.pause(false, true) && !screens.pause(false, false));
        screens.dialog = Some((Dialog::notice("About", vec![], SIZE), Asking::Notice));
        assert_eq!(screens.taking(Group::OverProgram), Some(Kind::Dialog));
        assert!(screens.dims());
        screens.close_all(Belongs::Desktop);
        assert!(screens.color_window.is_none() && screens.welcome.is_some());
        screens.close_all(Belongs::SimpleUi);
        assert!(screens.welcome.is_none() && screens.dialog.is_some());
    }

    #[test]
    fn the_licenses_take_the_event_over_the_pause_menu() {
        let mut screens = Screens::default();
        let settings = MenuSettings::of(&sb_runtime::settings::Settings::default());
        screens.pause_menu = Some(PauseMenu::new(true, true, true, settings, SIZE));
        assert_eq!(screens.taking(Group::First), Some(Kind::PauseMenu));
        screens.licenses = Some(LicensesWindow::new(SIZE));
        assert_eq!(screens.taking(Group::First), Some(Kind::Licenses));
        assert_eq!(
            screens.input_screen(),
            crate::input::inputs::LICENSES_SCREEN
        );
        // Neither UI's switch closes them: both UIs open them.
        screens.close_all(Belongs::Desktop);
        screens.close_all(Belongs::SimpleUi);
        assert!(screens.licenses.is_some() && screens.pause_menu.is_none());
    }
}
