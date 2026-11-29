//! Keys that do not produce text: the character codes INKEY$ returns for
//! them, which the frontend reports and the editor takes, and SmileBASIC
//! 4's own [`codes`] for them, which wait in the key buffers.

pub const HOME: u16 = 0x02;
pub const END: u16 = 0x03;
pub const BACKSPACE: u16 = 0x08;
pub const TAB: u16 = 0x09;
pub const ENTER: u16 = 0x0D;
pub const DELETE: u16 = 0x10;
pub const PAGE_UP: u16 = 0x11;
pub const PAGE_DOWN: u16 = 0x12;
pub const INSERT: u16 = 0x1A;
pub const ESCAPE: u16 = 0x1B;
pub const RIGHT: u16 = 0x1C;
pub const LEFT: u16 = 0x1D;
pub const UP: u16 = 0x1E;
pub const DOWN: u16 = 0x1F;

/// SmileBASIC 4's codes for keys that are not characters, as `PUSHKEY` takes
/// them and as they wait in the key buffers. INKEY$ returns other values for
/// them: see [`key_value`].
pub mod codes {
    pub const UP: u32 = 0x10000;
    pub const DOWN: u32 = 0x10001;
    pub const LEFT: u32 = 0x10002;
    pub const RIGHT: u32 = 0x10003;
    pub const BACKSPACE: u32 = 0x10004;
    pub const DELETE: u32 = 0x10005;
    pub const PAGE_UP: u32 = 0x10006;
    pub const PAGE_DOWN: u32 = 0x10007;
    pub const TAB: u32 = 0x10008;
    pub const HOME: u32 = 0x10009;
    pub const END: u32 = 0x1000A;
    pub const FILE_TOP: u32 = 0x1000C;
    pub const FILE_END: u32 = 0x1000D;
    pub const DELETE_LINE: u32 = 0x1000F;
    pub const SELECT_START: u32 = 0x10013;
    pub const SELECT_STOP: u32 = 0x10014;
    pub const COPY: u32 = 0x10015;
    pub const CUT: u32 = 0x10016;
    pub const PASTE: u32 = 0x10017;
    pub const CLEAR_LINE: u32 = 0x10018;
    pub const ESCAPE: u32 = 0x10029;
    pub const INSERT: u32 = 0x10053;
    pub const ENTER: u32 = 0x0D;
    /// Marks a key typed by a controller, which `INKEY$(1)` skips.
    pub const FROM_PAD: u32 = 0x20000;
    /// The code itself, without [`FROM_PAD`].
    pub const CODE: u32 = FROM_PAD - 1;
}

/// Converts a key that the frontend reports as one of this module's
/// values to SmileBASIC 4's code.
pub(crate) fn key_code(key: u16) -> u32 {
    match key {
        UP => codes::UP,
        DOWN => codes::DOWN,
        LEFT => codes::LEFT,
        RIGHT => codes::RIGHT,
        BACKSPACE => codes::BACKSPACE,
        DELETE => codes::DELETE,
        PAGE_UP => codes::PAGE_UP,
        PAGE_DOWN => codes::PAGE_DOWN,
        TAB => codes::TAB,
        HOME => codes::HOME,
        END => codes::END,
        ESCAPE => codes::ESCAPE,
        INSERT => codes::INSERT,
        c => u32::from(c),
    }
}

/// The character INKEY$ returns for a code, one of this module's values
/// or a character; 0 when the code has none, and the next key is then
/// read instead.
pub(crate) fn key_value(code: u32) -> u16 {
    match code & codes::CODE {
        codes::UP => UP,
        codes::DOWN => DOWN,
        codes::LEFT => LEFT,
        codes::RIGHT => RIGHT,
        codes::BACKSPACE => BACKSPACE,
        codes::DELETE => DELETE,
        codes::PAGE_UP => PAGE_UP,
        codes::PAGE_DOWN => PAGE_DOWN,
        codes::TAB => TAB,
        codes::HOME | 0x1000C => HOME,
        codes::END | 0x1000D => END,
        codes::ESCAPE => ESCAPE,
        codes::INSERT => INSERT,
        c => u16::try_from(c).unwrap_or(0),
    }
}
