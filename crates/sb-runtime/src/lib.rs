//! Platform-independent runtime: graphics composition, sound synthesis and
//! the virtual file system. Frontends only consume the finished frame and
//! audio buffers.

mod args;
pub mod commands;
pub mod editor;
pub mod error_lines;
pub mod font;
pub mod graphics;
pub mod input;
pub mod keys;
pub mod machine;
pub mod runtime;
pub mod settings;
pub mod sound;
pub mod speed;
pub mod storage;
mod sub;

pub use commands::files::program_text;
pub use commands::system::PerfStats;
pub use graphics::framebuffer::Framebuffer;
pub use runtime::Runtime;

/// Program slots PRG0 to PRG5.
pub const SLOTS: usize = 6;

/// The emulator's version, followed by the commit it was built from when
/// the build knows it, as in `0.1.0+4e42491`. `SB_COMMIT` at build time
/// sets the commit, or omits it when empty.
pub const VERSION: &str = env!("SB_VERSION");

/// [`sb_core::BUILD_OPTIONS`]: empty in a default build, `unchecked-vars`
/// in one with that feature.
pub const BUILD_OPTIONS: &str = sb_core::BUILD_OPTIONS;

/// The native code's switch and costs, with the `jit` feature.
#[cfg(feature = "jit")]
pub use sb_core::jit;
