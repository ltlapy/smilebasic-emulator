//! Where a program goes when it ends, for the programs that the
//! emulator's own screens run: Projects, the Simple UI's game list and a
//! project package.

use crate::projects::Memory;
use crate::simple_ui;

/// What the screens that run programs keep for the return to them.
pub struct Home {
    /// Where Projects were when Run left them.
    pub projects: Memory,
    /// Where the game list was left.
    pub list: simple_ui::Memory,
    /// The program that the game list, the command line or a package ran
    /// last, for the pause menu's Restart.
    pub ran: Option<String>,
}
