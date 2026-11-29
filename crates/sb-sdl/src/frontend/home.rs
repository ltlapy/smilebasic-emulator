//! Where a program goes when it ends, for the programs that the
//! emulator's own screens run: Projects, the Simple UI's game list and a
//! project package. The machine follows such a program as its "home" run
//! ([`Machine::run_home`]); the screen it returns to is decided here, when
//! it ends.

use sb_runtime::machine::Machine;
use sdl3::event::Event;
use sdl3::gamepad::Button;
use sdl3::keyboard::{Keycode, Mod};

use crate::frontend::events;
use crate::frontend::screens::Screens;
use crate::input::keys::function_key;
use crate::ui::toast::Toasts;
use crate::windows::projects::{Memory, ProjectManager};
use crate::windows::simple_ui::{self, game_list::GameList};

/// The screen that the end of a program run by one of the screens leads
/// to. It follows what shows when the program ends, not what ran it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lead {
    /// The window of a package that runs isolated, whichever screen ran
    /// the program; `Package::follow` shows it.
    Package,
    GameList,
    Projects,
}

/// Where the end of a program leads now, with the Simple UI on if
/// `simple_ui`.
pub fn lead(screens: &Screens, simple_ui: bool) -> Lead {
    if screens.package_isolated() {
        Lead::Package
    } else if simple_ui {
        Lead::GameList
    } else {
        Lead::Projects
    }
}

/// What the screens that run programs keep for the return to them.
pub struct Home {
    /// Where Projects were when Run left them.
    pub projects: Memory,
    /// Where the game list was left.
    pub list: simple_ui::game_list::Memory,
    /// The program that the game list, the command line or a package ran
    /// last, for the pause menu's Restart.
    pub ran: Option<String>,
}

impl Home {
    /// Once an iteration, before the events: follows a program that one of
    /// the screens ran to its end, and opens the screen it returns to on a
    /// display of `size`.
    pub fn follow(
        &mut self,
        machine: &mut Machine,
        screens: &mut Screens,
        simple_ui: bool,
        size: (u32, u32),
        toasts: &mut Toasts,
    ) {
        // A package's program that ended shows the package's window, before
        // anything below takes the end.
        if let Some(open) = &mut screens.package {
            let outcome = open.follow(machine, size, simple_ui);
            events::package_outcome(outcome, screens, &mut self.ran, toasts);
        }
        // The program that Projects ran has ended: back to Projects. If the
        // manager was opened some other way, a wait for a button ends.
        if screens.manager.is_some() {
            machine.home_leave();
        } else if simple_ui {
            // The game list opens below, whenever nothing runs.
            simple_ui_ended(machine);
        } else if machine.home_done() {
            screens.manager = Some(ProjectManager::reopen(
                &machine.rt.storage,
                size,
                &self.projects,
            ));
        }
        // The Simple UI rests in the game list, never in DIRECT mode or
        // the editor, which a breakpoint may open.
        if simple_ui {
            if machine.is_editing() {
                machine.toggle_editor();
            }
            if screens.game_list.is_none()
                && screens.pause_menu.is_none()
                && !machine.is_running()
                && !machine.home_waiting()
                && lead(screens, simple_ui) == Lead::GameList
            {
                screens.game_list = Some(GameList::new(&machine.rt.storage, size, &self.list));
            }
        }
    }

    /// An event while an error in a program that a screen ran waits for a
    /// press, with no screen open. Only a new press of A or Enter does
    /// anything on the keyboard and the pad: it opens the screen the
    /// program returns to, on a display of `size`. The window and its menu
    /// bar work as usual, and so do the keys of the menu bar and of
    /// Projects where the wait ends in Projects. Returns true if the event
    /// goes no further.
    pub fn waiting_event(
        &self,
        event: &Event,
        machine: &mut Machine,
        screens: &mut Screens,
        simple_ui: bool,
        size: (u32, u32),
    ) -> bool {
        let ctrl = |keymod: Mod| keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD);
        match event {
            Event::KeyDown {
                keycode: Some(Keycode::Return | Keycode::KpEnter),
                repeat: false,
                ..
            }
            | Event::GamepadButtonDown {
                button: Button::East,
                ..
            } => {
                if machine.home_press() {
                    match lead(screens, simple_ui) {
                        Lead::Package => {}
                        Lead::GameList => {
                            machine.tidy();
                            let storage = &machine.rt.storage;
                            screens.game_list = Some(GameList::new(storage, size, &self.list));
                        }
                        Lead::Projects => {
                            let storage = &machine.rt.storage;
                            screens.manager =
                                Some(ProjectManager::reopen(storage, size, &self.projects));
                        }
                    }
                }
                true
            }
            Event::KeyDown {
                keycode: Some(key),
                keymod,
                ..
            } if function_key(*key).is_none()
                && !(matches!(key, Keycode::F8 | Keycode::F12)
                    && lead(screens, simple_ui) == Lead::Projects)
                && !ctrl(*keymod)
                && !keymod
                    .intersects(Mod::LALTMOD | Mod::RALTMOD | Mod::LGUIMOD | Mod::RGUIMOD) =>
            {
                true
            }
            Event::TextInput { .. } => true,
            Event::GamepadButtonDown { button, .. } if *button != Button::Back => true,
            _ => false,
        }
    }
}

// After END, STOP, the + button, an error once A is pressed, Return to
// Game list and Restart, the Simple UI returns to its game list with the
// sound stopped and the screens in the state that ACLS leaves: the same
// tidying that `tidy_on_end` does when a program ends. The Simple UI does
// this regardless of that setting.

/// Whether the program the game list ran has ended by itself or by the +
/// button. If so, the machine is tidied. An error waits for A instead.
fn simple_ui_ended(machine: &mut Machine) -> bool {
    let done = machine.home_done();
    if done {
        machine.tidy();
    }
    done
}

/// Stops the program the game list ran, or ends the wait after its error,
/// for the game list or a restart.
pub fn simple_ui_leave(machine: &mut Machine) {
    machine.stop();
    machine.home_leave();
    machine.home_done();
    machine.tidy();
}

/// Runs a program that the game list chose, in its project, to come back
/// to the list when it ends. Returns false, with a notice, if it could not.
pub fn run_from_list(
    machine: &mut Machine,
    project: &str,
    file: &str,
    toasts: &mut Toasts,
) -> bool {
    let storage = &mut machine.rt.storage;
    if storage.project() != project
        && let Err(e) = storage.set_project(project)
    {
        let label = sb_runtime::storage::confirm::project_label(project);
        toasts.push(format!("Could not switch to project {label}: {e}"));
        return false;
    }
    match machine.run_home(file) {
        Ok(()) => true,
        Err(e) => {
            toasts.push(format!("Could not load {file}: {e}"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_runtime::Runtime;
    use sb_runtime::font::Font;
    use sb_runtime::storage::Storage;

    /// A machine with a project GAME whose programs are `programs`, as
    /// (name, source), with the desktop's `tidy_on_end` off.
    fn game_machine(tag: &str, programs: &[(&str, &str)]) -> (Machine, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("sb-main-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut rt = Runtime::for_tests(Font::blank());
        rt.settings.tidy_on_end = false;
        rt.storage = Storage::new(dir.clone());
        rt.storage.create_project("GAME").unwrap();
        for (name, source) in programs {
            std::fs::write(dir.join("GAME").join(format!("T{name}")), source).unwrap();
        }
        let mut m = Machine::new(rt);
        m.boot();
        (m, dir)
    }

    /// Whether the screens and sound are in the state that ACLS and SNDSTOP
    /// leave.
    fn tidy(m: &Machine) -> bool {
        m.rt.back_color == 0xFF00_0000 && m.rt.sound.inspect_tracks().is_empty()
    }

    const UNTIDY: &str = "BACKCOLOR #C_RED\nBGMPLAY 1\n";

    #[test]
    fn an_end_leads_to_the_screen_of_the_ui_that_shows() {
        let screens = Screens::default();
        assert_eq!(lead(&screens, true), Lead::GameList);
        assert_eq!(lead(&screens, false), Lead::Projects);
    }

    #[test]
    fn simple_ui_tidies_whenever_it_goes_back_to_the_list() {
        let ends = format!("{UNTIDY}END\n");
        let spins = format!("{UNTIDY}WHILE 1:VSYNC:WEND\n");
        let fails = format!("{UNTIDY}DIM A[2]\nA[5]=1\n");
        let programs = [
            ("MAIN.PRG", ends.as_str()),
            ("SPIN.PRG", spins.as_str()),
            ("FAIL.PRG", fails.as_str()),
        ];
        let (mut m, dir) = game_machine("tidy", &programs);
        let mut toasts = Toasts::default();
        let mut run = |m: &mut Machine, file: &str| {
            assert!(run_from_list(m, "GAME", file, &mut toasts));
            for _ in 0..3 {
                m.frame();
            }
        };
        // END.
        run(&mut m, "MAIN.PRG");
        assert!(!m.is_running() && !tidy(&m));
        assert!(simple_ui_ended(&mut m));
        assert!(tidy(&m));
        // The + button.
        run(&mut m, "SPIN.PRG");
        assert!(m.is_running() && !simple_ui_ended(&mut m) && !tidy(&m));
        m.sysreq();
        m.frame();
        assert!(simple_ui_ended(&mut m));
        assert!(tidy(&m));
        // Return to Game list, and Restart, which goes the same way.
        run(&mut m, "SPIN.PRG");
        simple_ui_leave(&mut m);
        assert!(!m.is_running() && tidy(&m));
        assert!(!simple_ui_ended(&mut m), "nothing more to do");
        // An error stays readable until A, and its press tidies.
        run(&mut m, "FAIL.PRG");
        assert!(m.home_waiting() && !simple_ui_ended(&mut m));
        assert!(!tidy(&m), "the message stays unchanged");
        for _ in 0..30 {
            m.frame();
        }
        assert!(m.home_press());
        m.tidy();
        assert!(tidy(&m));
        // An error left for Return to Game list.
        run(&mut m, "FAIL.PRG");
        simple_ui_leave(&mut m);
        assert!(!m.home_waiting() && tidy(&m));
        // On the desktop the setting decides, as before.
        run(&mut m, "MAIN.PRG");
        assert!(m.home_done() && !tidy(&m));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
