//! The window's loop and what it keeps between iterations: the screens and
//! the order in which they get an event, the pacing of frames, where
//! things go in the windows, and the drawing of each window's UI.

pub mod clipboard;
pub mod draw;
pub mod events;
pub mod frames;
pub mod home;
pub mod pacing;
pub mod placement;
pub mod screens;
pub mod standby;
pub mod window;
