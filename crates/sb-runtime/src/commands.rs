//! The BASIC commands, by family. Each file adds the commands of one
//! family to [`crate::Runtime`], with the checks of their arguments.

pub(crate) mod devices;
pub mod dialog;
pub mod env;
pub(crate) mod files;
pub(crate) mod grp;
pub(crate) mod help;
pub mod input;
pub(crate) mod loadsave;
pub(crate) mod prg;
pub(crate) mod screen;
pub(crate) mod snd;
pub(crate) mod sp;
pub(crate) mod system;
pub(crate) mod txt;
