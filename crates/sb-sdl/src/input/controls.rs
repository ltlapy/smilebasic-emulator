//! The input that programs read from controllers, the mouse and the
//! keyboard: SDL's gamepads and keys turned into the runtime's input state
//! each frame.

pub mod typing;

use sb_runtime::commands::input::{KeysRead, Mouse, PADS, State, Tap};
use sdl3::event::Event;
use sdl3::gamepad::{Axis, Button, Gamepad};
use sdl3::keyboard::{KeyboardState, Scancode};
use sdl3::mouse::MouseState;

use crate::frontend::placement::{Mapping, SB4_DISPLAY};
use crate::input::stick_mouse::{StickMouse, StickRole};
use sdl3::{GamepadSubsystem, Sdl};

/// The bit in BUTTON's value of one of SDL's buttons, for the bench.
pub fn button_bit(button: Button) -> u32 {
    (PAD_BUTTONS.iter())
        .find(|(b, _)| *b == button)
        .map_or(0, |(_, id)| 1 << id)
}

/// The button a press of SDL's `button` stands for: itself, or with
/// `swap` (the setting Swap A/B and X/Y) the face button across from it,
/// A for B and X for Y. Everything that reads a controller goes through
/// this or [`pad_buttons`], so that programs and the emulator's own
/// screens agree on which button is A. It is its own inverse.
pub fn face(button: Button, swap: bool) -> Button {
    match (swap, button) {
        (true, Button::East) => Button::South,
        (true, Button::South) => Button::East,
        (true, Button::North) => Button::West,
        (true, Button::West) => Button::North,
        (_, button) => button,
    }
}

/// Sets the button of a button event to the one [`face`] returns. This is
/// the first thing done with every event the system gives.
pub fn swap_event(event: &mut Event, swap: bool) {
    if let Event::GamepadButtonDown { button, .. } | Event::GamepadButtonUp { button, .. } = event {
        *button = face(*button, swap);
    }
}

/// SDL's buttons to read for BUTTON's ids: [`PAD_BUTTONS`], or with
/// `swap` the same with A and B, and X and Y, traded the same way [`face`]
/// trades them.
fn pad_buttons(swap: bool) -> &'static [(Button, u32); 12] {
    if swap { &SWAPPED_BUTTONS } else { &PAD_BUTTONS }
}

/// BUTTON's bits for the buttons `down` says are held, as [`face`] reads
/// them.
fn held_buttons(down: impl Fn(Button) -> bool, swap: bool) -> u32 {
    (pad_buttons(swap).iter())
        .filter(|&&(button, _)| down(button))
        .fold(0, |bits, (_, id)| bits | 1 << id)
}

/// SDL's buttons for BUTTON's ids, by position: the top face button is
/// #B_RUP regardless of its label.
const PAD_BUTTONS: [(Button, u32); 12] = [
    (Button::North, 0),
    (Button::South, 1),
    (Button::West, 2),
    (Button::East, 3),
    (Button::DPadUp, 4),
    (Button::DPadDown, 5),
    (Button::DPadLeft, 6),
    (Button::DPadRight, 7),
    (Button::LeftShoulder, 8),
    (Button::RightShoulder, 9),
    (Button::LeftStick, 12),
    (Button::RightStick, 13),
];

/// [`PAD_BUTTONS`] with the face buttons traded: #B_RUP is the left one,
/// #B_RRIGHT the bottom one.
const SWAPPED_BUTTONS: [(Button, u32); 12] = [
    (Button::West, 0),
    (Button::East, 1),
    (Button::North, 2),
    (Button::South, 3),
    (Button::DPadUp, 4),
    (Button::DPadDown, 5),
    (Button::DPadLeft, 6),
    (Button::DPadRight, 7),
    (Button::LeftShoulder, 8),
    (Button::RightShoulder, 9),
    (Button::LeftStick, 12),
    (Button::RightStick, 13),
];

/// Keys for the first controller's buttons when they are allowed to press
/// them. The face buttons follow the Switch's layout: A on the right.
// TODO: editable with the key layout settings once they exist.
pub const KEY_BUTTONS: [(Scancode, u32); 12] = [
    (Scancode::S, 0),
    (Scancode::X, 1),
    (Scancode::A, 2),
    (Scancode::Z, 3),
    (Scancode::Up, 4),
    (Scancode::Down, 5),
    (Scancode::Left, 6),
    (Scancode::Right, 7),
    (Scancode::Q, 8),
    (Scancode::W, 9),
    (Scancode::_1, 10),
    (Scancode::_2, 11),
];

/// The time a key stays out of [`KEY_BUTTONS`] after the program last read
/// it, in frames. It is long enough for programs that read the keyboard only
/// now and then, and short enough that a game's name entry does not cost the
/// rest of the game its keys.
const KEY_RESERVED_FRAMES: u16 = 60;

/// The keys of [`KEY_BUTTONS`] that press their buttons now. A key the
/// program has lately read for itself does not press its button, or the same
/// press would act twice: a typing program that also takes the controller
/// would have A delete the letter it types.
#[derive(Debug, Default)]
pub struct KeyButtons {
    reserved: [u16; KEY_BUTTONS.len()],
}

impl KeyButtons {
    /// Called once per frame, with what the program read in that frame.
    pub fn update(&mut self, read: KeysRead) {
        for (left, (key, _)) in self.reserved.iter_mut().zip(KEY_BUTTONS) {
            if read.covers(key as i32 as u8) {
                *left = KEY_RESERVED_FRAMES;
            } else {
                *left = left.saturating_sub(1);
            }
        }
    }

    /// Whether no key would press a button now.
    pub fn all_reserved(&self) -> bool {
        self.reserved.iter().all(|&left| left > 0)
    }

    /// The buttons pressed by the keys for which `down` says so.
    pub fn buttons(&self, down: impl Fn(Scancode) -> bool) -> u32 {
        (self.reserved.iter().zip(KEY_BUTTONS))
            .filter(|&(&left, (key, _))| left == 0 && down(key))
            .fold(0, |bits, (_, (_, id))| bits | 1 << id)
    }
}

/// KEYBOARD's modifier bits, Windows key, Shift, Ctrl and Alt, from the keys
/// held rather than from SDL's modifier state. SDL takes that from what the
/// layout makes of a key, so a Korean layout that turns Right Alt into
/// Han/Eng would not report Alt, while KEYBOARD sees the key itself.
fn modifiers(down: impl Fn(Scancode) -> bool) -> u32 {
    use Scancode::{LAlt, LCtrl, LGui, LShift, RAlt, RCtrl, RGui, RShift};
    [[LGui, RGui], [LShift, RShift], [LCtrl, RCtrl], [LAlt, RAlt]]
        .iter()
        .enumerate()
        .fold(0, |bits, (i, keys)| {
            bits | u32::from(keys.iter().any(|&k| down(k))) << i
        })
}

/// The tilt at which a stick counts as held through a screen: where it
/// starts to type keys for a program, past any drift.
pub(crate) const CARRIED_STICK: f64 = 0.3;

/// The bench's keys come from this keyboard, which does not exist, so that
/// they stay out of [`Controls::taps`], the same as they stay out of what is
/// held.
pub const BENCH_KEYBOARD: u32 = u32::MAX;

/// The presses or releases of an event for the program, for
/// [`sb_runtime::commands::input::Input::tap`]: a key, and the controller
/// button it presses; or a controller's button.
pub type Taps = [Option<(Tap, bool)>; 2];

/// ZL and ZR's triggers, and their bits in BUTTON's value.
const TRIGGERS: [(Axis, u32); 2] = [(Axis::TriggerLeft, 10), (Axis::TriggerRight, 11)];

/// Returns what a controller's event presses or releases, as controller
/// `pad`, 0 to 3: a button as [`face`] made it, or a trigger past its
/// threshold one way or the other, by `triggers`, which this keeps.
fn pad_tap(event: &Event, pad: usize, triggers: &mut [bool; 2]) -> Option<(Tap, bool)> {
    let (bits, down) = match *event {
        Event::GamepadButtonDown { button, .. } => (button_bit(button), true),
        Event::GamepadButtonUp { button, .. } => (button_bit(button), false),
        Event::GamepadAxisMotion { axis, value, .. } => {
            let i = TRIGGERS.iter().position(|&(a, _)| a == axis)?;
            let down = value > TRIGGER;
            if std::mem::replace(&mut triggers[i], down) == down {
                return None;
            }
            (1 << TRIGGERS[i].1, down)
        }
        _ => return None,
    };
    // Select, Start and the like have no bit.
    (bits != 0).then_some((Tap::Buttons(pad, bits), down))
}

/// Returns what a key's event presses or releases: the key, by its USB
/// usage ID, and with `buttons`, when the keyboard is a controller too, the
/// button of controller 1 it presses. A key's repeat and the bench's keys
/// press nothing.
fn key_taps(event: &Event, buttons: Option<&KeyButtons>) -> Taps {
    let (key, down) = match *event {
        Event::KeyDown {
            scancode: Some(key),
            repeat: false,
            which,
            ..
        } if which != BENCH_KEYBOARD => (key, true),
        Event::KeyUp {
            scancode: Some(key),
            which,
            ..
        } if which != BENCH_KEYBOARD => (key, false),
        _ => return [None; 2],
    };
    let usage = u8::try_from(key as i32).ok().filter(|&usage| usage != 0);
    let bits = buttons.map_or(0, |b| b.buttons(|k| k == key));
    [
        usage.map(|usage| (Tap::Key(usage), down)),
        (bits != 0).then_some((Tap::Buttons(0, bits), down)),
    ]
}

/// The mouse's left and right buttons, as MBUTTON's bits.
pub const LEFT_BUTTON: u32 = 1 << 0;

pub const RIGHT_BUTTON: u32 = 1 << 1;

/// Keeps from the program what was pressed for one of the emulator's own
/// screens, such as the A that chose Run in Projects: a button or stick held
/// when the screen closes reads as released until it really is released, so
/// that it neither types Enter nor reads as a press beneath or after the
/// screen. The same applies to a key, as KEYBOARD reads it, and a mouse
/// button, and to a mouse button that clicked the menu bar or a panel, which
/// are not screens: see [`Carried::took_mouse`].
#[derive(Debug, Default)]
pub struct Carried {
    buttons: [u32; PADS],
    sticks: [[bool; 2]; PADS],
    /// Mouse buttons, as MBUTTON's bits.
    mouse: u32,
    /// Keys, as [`State::keys`] and [`State::modifiers`] have them.
    keys: [u64; 4],
    modifiers: u32,
    /// A screen had the controls at the end of the last frame.
    screen: bool,
    /// The program saw nothing pressed in the last frame.
    blanked: bool,
}

impl Carried {
    /// Returns the part of `state` that the program sees, once per frame.
    /// `screen` means a screen has the controls now, so that the program sees
    /// nothing at all. The frame in which the screen closes has no buttons or
    /// sticks yet, because the press that closed it came in that frame,
    /// regardless of the order of the events.
    pub fn program_sees(&mut self, mut state: State, screen: bool) -> State {
        let was_screen = std::mem::replace(&mut self.screen, screen);
        self.blanked = screen || was_screen;
        for (i, pad) in state.pads.iter_mut().enumerate() {
            let tilted = pad
                .sticks
                .map(|(x, y)| x.abs() > CARRIED_STICK || y.abs() > CARRIED_STICK);
            if screen || was_screen {
                self.buttons[i] = pad.buttons;
                self.sticks[i] = tilted;
                pad.buttons = 0;
                pad.sticks = Default::default();
                continue;
            }
            self.buttons[i] &= pad.buttons;
            pad.buttons &= !self.buttons[i];
            for (id, tilted) in tilted.into_iter().enumerate() {
                self.sticks[i][id] &= tilted;
                if self.sticks[i][id] {
                    pad.sticks[id] = (0.0, 0.0);
                }
            }
        }
        if screen || was_screen {
            self.mouse = state.mouse.buttons;
            (self.keys, self.modifiers) = (state.keys, state.modifiers);
        } else {
            self.mouse &= state.mouse.buttons;
            self.modifiers &= state.modifiers;
        }
        state.mouse.buttons &= !self.mouse;
        state.modifiers &= !self.modifiers;
        for (carried, keys) in self.keys.iter_mut().zip(&mut state.keys) {
            *carried &= *keys;
            *keys &= !*carried;
        }
        if screen { State::default() } else { state }
    }

    /// The emulator used a press of the mouse buttons `bits` (MBUTTON's
    /// bits) for a part of its own that is not a screen, such as the menu
    /// bar: the program reads them as released until they are released. Called
    /// before the frame's [`Carried::program_sees`].
    pub fn took_mouse(&mut self, bits: u32) {
        self.mouse |= bits;
    }

    /// Whether [`Carried::program_sees`] removed every button and stick in
    /// its last frame, because a screen had the controls in that frame or the
    /// one before: a press or release in that frame then does not belong to
    /// the program either.
    pub fn blanked(&self) -> bool {
        self.blanked
    }
}

/// Puts the pointer at the screen's pixel `screen`, of a screen `size`
/// big, and the pixel `display` of SmileBASIC 4's display, which
/// [`Mapping::lcd`] maps. The program reads a pointer past the edges of
/// either as on the nearest edge.
pub fn place_mouse(m: &mut Mouse, (sx, sy): (i32, i32), (w, h): (i32, i32), display: (i32, i32)) {
    (m.x, m.y) = (sx.clamp(0, w - 1), sy.clamp(0, h - 1));
    m.display = on_display(display);
    m.on_screen = (0..w).contains(&sx) && (0..h).contains(&sy);
}

/// `(x, y)` kept on [`SB4_DISPLAY`].
pub(crate) fn on_display((x, y): (i32, i32)) -> (i32, i32) {
    let (w, h) = (SB4_DISPLAY.0 as i32, SB4_DISPLAY.1 as i32);
    (x.clamp(0, w - 1), y.clamp(0, h - 1))
}

/// The distance a trigger travels before it counts as ZL or ZR pressed.
const TRIGGER: i16 = i16::MAX / 2;

/// Sticks read as centered until tilted this far.
const DEAD_ZONE: f64 = 0.15;

pub struct Controls {
    subsystem: GamepadSubsystem,
    /// Controllers 1 to 4, in the order they were connected.
    pads: Vec<Gamepad>,
    pub mouse: Mouse,
    pub key_buttons: KeyButtons,
    pub carried: Carried,
    /// The setting Swap A/B and X/Y, for the next event and state.
    pub swap: bool,
    /// Buttons held on the first controller, as SDL places them, for the
    /// bench.
    pub bench: u32,
    /// Each controller's triggers held past their threshold, as their
    /// events last said, for [`Controls::taps`].
    triggers: [[bool; 2]; PADS],
    pub stick_mouse: StickMouse,
}

fn stick(pad: &Gamepad, x: Axis, y: Axis) -> (f64, f64) {
    let read = |a| (f64::from(pad.axis(a)) / f64::from(i16::MAX)).clamp(-1.0, 1.0);
    let (x, y) = (read(x), read(y));
    // A Switch stick stays within a circle of radius 1, and programs index
    // arrays by its length; gamepads that reach the corners of a square
    // are brought into that circle.
    match x.hypot(y) {
        len if len < DEAD_ZONE => (0.0, 0.0),
        len if len > 1.0 => (x / len, y / len),
        _ => (x, y),
    }
}

impl Controls {
    pub fn new(sdl: &Sdl) -> Result<Controls, sdl3::Error> {
        Ok(Controls {
            subsystem: sdl.gamepad()?,
            pads: Vec::new(),
            mouse: Mouse::default(),
            key_buttons: KeyButtons::default(),
            carried: Carried::default(),
            swap: false,
            bench: 0,
            triggers: Default::default(),
            stick_mouse: StickMouse::default(),
        })
    }

    /// Returns the number of connected gamepads.
    pub fn gamepads(&self) -> usize {
        self.pads.len()
    }

    /// Opens controllers when they are connected, and drops them when they
    /// are removed; a button's event gets the button [`face`] makes of it.
    /// Called first for every event the system gives.
    pub fn event(&mut self, event: &mut Event) {
        swap_event(event, self.swap);
        self.stick_mouse.select.event(event);
        match *event {
            Event::GamepadAdded { which, .. } if self.pads.len() < PADS => {
                match self.subsystem.open(which) {
                    Ok(pad) => self.pads.push(pad),
                    Err(e) => eprintln!("could not open a controller: {e}"),
                }
            }
            Event::GamepadRemoved { which, .. } => {
                self.pads.retain(|p| p.id().is_ok_and(|id| id != which));
                // The others may have moved up.
                self.triggers = Default::default();
            }
            _ => {}
        }
    }

    /// The presses and releases of `event` for the program, which
    /// [`sb_runtime::commands::input::Input::tap`] keeps for the next frame
    /// in case what is held then misses them. Called after
    /// [`Controls::event`], for events the system gave.
    /// `keys_press_buttons` means the keyboard presses controller 1's
    /// buttons too.
    pub fn taps(&mut self, event: &Event, keys_press_buttons: bool) -> Taps {
        let (Event::GamepadButtonDown { which, .. }
        | Event::GamepadButtonUp { which, .. }
        | Event::GamepadAxisMotion { which, .. }) = *event
        else {
            return key_taps(event, keys_press_buttons.then_some(&self.key_buttons));
        };
        // No controller has the id 0: the bench's buttons come with id 0,
        // and belong to controller 1.
        let pad = match which == 0.into() {
            true => Some(0),
            false => (self.pads.iter()).position(|p| p.id().is_ok_and(|id| id == which)),
        };
        match pad {
            Some(pad) => {
                let tap = pad_tap(event, pad, &mut self.triggers[pad]);
                [
                    tap.filter(|&(tap, _)| !self.stick_mouse.holds_back(pad, tap)),
                    None,
                ]
            }
            None => [None; 2],
        }
    }

    /// [`StickMouse::frame`] for `state` as [`Controls::state`] made it,
    /// from where the pointer is now.
    pub fn stick_pointer(&mut self, state: &mut State, role: StickRole) -> Option<(i32, i32)> {
        (self.stick_mouse).frame(state, role, self.mouse.display)
    }

    /// Turns `event` into a click of the left mouse button where R3 clicks
    /// for the emulator's screens (`role`), at the pointer on `window`, whose
    /// coordinates `map` (a [`Mapping::lcd`]) has. Called after
    /// [`Controls::event`] and before [`Controls::taps`], so that the program
    /// has no tap of that R3.
    pub fn stick_click(&mut self, event: &mut Event, role: StickRole, window: u32, map: Mapping) {
        let at = map.display_to_window(self.mouse.display);
        self.stick_mouse.click(event, role, window, at);
    }

    /// Puts the pointer where [`Controls::stick_pointer`] moved it, in
    /// `state` too; the arguments are those of [`place_mouse`].
    pub fn place_pointer(
        &mut self,
        state: &mut State,
        screen: (i32, i32),
        size: (i32, i32),
        display: (i32, i32),
    ) {
        place_mouse(&mut self.mouse, screen, size, display);
        state.mouse = Mouse {
            buttons: state.mouse.buttons,
            ..self.mouse
        };
    }

    /// Returns the state the program sees now. `keys_press_buttons` lets the
    /// keyboard press the first controller's buttons too.
    pub fn state(
        &self,
        keyboard: &KeyboardState,
        mouse: MouseState,
        keys_press_buttons: bool,
    ) -> State {
        let mut state = State::default();
        for (i, pad) in self.pads.iter().enumerate() {
            let p = &mut state.pads[i];
            p.connected = true;
            p.gamepad = true;
            p.buttons = held_buttons(|button| pad.button(button), self.swap);
            for (axis, id) in TRIGGERS {
                if pad.axis(axis) > TRIGGER {
                    p.buttons |= 1 << id;
                }
            }
            p.sticks = [
                stick(pad, Axis::LeftX, Axis::LeftY),
                stick(pad, Axis::RightX, Axis::RightY),
            ];
        }
        if self.bench != 0 {
            let bench = held_buttons(|b| self.bench & button_bit(b) != 0, self.swap);
            state.pads[0].buttons |= bench;
        }
        for (scancode, down) in keyboard.scancodes() {
            if let Ok(usage) = u8::try_from(scancode as i32) {
                state.set_key(usage, down);
            }
        }
        if keys_press_buttons {
            let pads = state.pads.iter().fold(0, |bits, p| bits | p.buttons);
            let keys = self
                .key_buttons
                .buttons(|key| keyboard.is_scancode_pressed(key));
            state.pads[0].buttons |= keys;
            state.key_pressed_buttons = keys & !pads;
        }
        state.modifiers = modifiers(|key| keyboard.is_scancode_pressed(key));
        state.mouse = Mouse {
            buttons: [
                mouse.left(),
                mouse.right(),
                mouse.middle(),
                mouse.x1(),
                mouse.x2(),
            ]
            .iter()
            .enumerate()
            .fold(0, |bits, (i, &down)| bits | u32::from(down) << i),
            ..self.mouse
        };
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdl3::keyboard::Mod;

    /// The button the A key presses: #B_RLEFT, which reads as Y.
    const A_KEY_BUTTON: u32 = 1 << 2;
    const S_KEY_BUTTON: u32 = 1 << 0;
    /// #B_RRIGHT, which is A.
    const A_BUTTON: u32 = 1 << 3;

    pub(super) fn holding(buttons: u32) -> State {
        let mut state = State::default();
        state.pads[0].buttons = buttons;
        state
    }

    /// Runs frames the same way the frontend does, each with the buttons held
    /// and whether a screen has the controls, and returns the number of
    /// characters INKEY$ has then.
    fn typed_after(frames: &[(u32, bool)]) -> usize {
        use sb_core::vm::{Status, Vm};
        let mut rt = sb_runtime::Runtime::for_tests(sb_runtime::font::Font::blank());
        let mut carried = Carried::default();
        for &(buttons, screen) in frames {
            rt.input.live = carried.program_sees(holding(buttons), screen);
            rt.begin_frame();
        }
        let source = "N=0:WHILE INKEY$()!=\"\":INC N:WEND:?N";
        let mut vm = Vm::new(sb_core::compile(source, &rt).unwrap());
        while vm.run(&mut rt, 100_000).unwrap() != Status::Ended {}
        let cell = rt.text[4].cell(0, 0).code;
        usize::from(cell - u16::from(b'0'))
    }

    /// The press that runs a project comes while Projects is open, and is
    /// still down in the frame it closes and after it.
    #[test]
    fn the_a_that_runs_a_project_types_nothing() {
        // Down in the frame Projects closes in.
        let run = [(0, true), (A_BUTTON, false), (A_BUTTON, false)];
        assert_eq!(typed_after(&run), 0);
        // Held long past when a held key would repeat.
        let mut held = vec![(A_BUTTON, true)];
        held.resize(60, (A_BUTTON, false));
        assert_eq!(typed_after(&held), 0);
        // While a screen is open nothing goes into the queue beneath it.
        assert_eq!(typed_after(&[(A_BUTTON, true), (0, true)]), 0);
    }

    #[test]
    fn a_new_press_after_a_screen_types() {
        let again = [
            (A_BUTTON, true),
            (A_BUTTON, false),
            (0, false),
            (A_BUTTON, false),
        ];
        assert_eq!(typed_after(&again), 1);
        // Pressed with the screen long gone.
        assert_eq!(typed_after(&[(0, true), (0, false), (A_BUTTON, false)]), 1);
    }

    /// #B_RDOWN, which is B.
    const B_BUTTON: u32 = 1 << 1;

    #[test]
    fn the_swap_trades_a_with_b_and_x_with_y_only() {
        let traded = [(Button::East, Button::South), (Button::North, Button::West)];
        for (a, b) in traded {
            assert_eq!((face(a, true), face(b, true)), (b, a));
            assert_eq!((face(a, false), face(b, false)), (a, b));
        }
        for button in [
            Button::DPadUp,
            Button::Back,
            Button::Start,
            Button::LeftShoulder,
        ] {
            assert_eq!(face(button, true), button);
        }
        // The table programs read by is the same trade.
        for ((button, id), (swapped, swapped_id)) in PAD_BUTTONS.iter().zip(&SWAPPED_BUTTONS) {
            assert_eq!((face(*button, true), *id), (*swapped, *swapped_id));
        }
    }

    #[test]
    fn events_and_held_buttons_swap_alike() {
        let down = |button| Event::GamepadButtonDown {
            timestamp: 0,
            which: 0.into(),
            button,
        };
        let up = |button| Event::GamepadButtonUp {
            timestamp: 0,
            which: 0.into(),
            button,
        };
        let button_of = |event: &Event| match *event {
            Event::GamepadButtonDown { button, .. } | Event::GamepadButtonUp { button, .. } => {
                Some(button)
            }
            _ => None,
        };
        for (swap, a) in [(false, Button::East), (true, Button::South)] {
            // The button the emulator's screens take as A...
            for mut event in [down(a), up(a)] {
                swap_event(&mut event, swap);
                assert_eq!(button_of(&event), Some(Button::East), "swap {swap}");
            }
            // ...and the one BUTTON reads as A.
            assert_eq!(held_buttons(|b| b == a, swap), A_BUTTON);
        }
        assert_eq!(held_buttons(|b| b == Button::East, true), B_BUTTON);
        assert_eq!(held_buttons(|b| b == Button::West, true), 1 << 0, "X");
        assert_eq!(held_buttons(|b| b == Button::DPadUp, true), 1 << 4);
        let mut quit = Event::Quit { timestamp: 0 };
        swap_event(&mut quit, true);
        assert!(matches!(quit, Event::Quit { .. }));
    }

    /// The A that turns the swap on, in the pause menu, is still held as the
    /// setting changes, and now reads as B. The program sees neither, not
    /// even once the menu has closed, until it is released.
    #[test]
    fn a_button_held_through_the_swap_reads_as_nothing() {
        let east = |b| b == Button::East;
        let none = |_| false;
        let mut carried = Carried::default();
        let mut sees = |held: u32, screen| carried.program_sees(holding(held), screen);
        // Pressed for the menu, then the setting flips.
        assert_eq!(sees(held_buttons(east, false), true).pads[0].buttons, 0);
        assert_eq!(sees(held_buttons(east, true), true).pads[0].buttons, 0);
        // The menu closes with the button still down.
        for _ in 0..3 {
            assert_eq!(sees(held_buttons(east, true), false).pads[0].buttons, 0);
        }
        assert_eq!(sees(held_buttons(none, true), false).pads[0].buttons, 0);
        // Pressed again, it is B.
        let again = sees(held_buttons(east, true), false);
        assert_eq!(again.pads[0].buttons, B_BUTTON);
        // Nor does it type anything for INKEY$.
        let a = held_buttons(east, false);
        let b = held_buttons(east, true);
        let frames = [(a, true), (b, true), (b, false), (b, false), (0, false)];
        assert_eq!(typed_after(&frames), 0);
    }

    /// With no screen open, a program sees what is held as usual.
    #[test]
    fn carried_leaves_other_buttons_alone() {
        let mut carried = Carried::default();
        carried.program_sees(holding(A_BUTTON), true);
        let closed = carried.program_sees(holding(A_BUTTON | S_KEY_BUTTON), false);
        assert_eq!(closed.pads[0].buttons, 0, "the frame it closes in");
        let after = carried.program_sees(holding(A_BUTTON | 1 << 1), false);
        assert_eq!(after.pads[0].buttons, 1 << 1, "pressed after");
    }

    #[test]
    fn a_click_on_a_screen_or_the_menu_bar_is_none_of_the_programs() {
        let clicking = |buttons| {
            let mut state = State::default();
            state.mouse.buttons = buttons;
            state
        };
        let (left, right) = (1, 2);
        let mut carried = Carried::default();
        // A click that closes a screen, still held after it.
        carried.program_sees(clicking(left), true);
        let closed = carried.program_sees(clicking(left), false);
        assert_eq!(closed.mouse.buttons, 0, "the frame it closes in");
        let held = carried.program_sees(clicking(left | right), false);
        assert_eq!(held.mouse.buttons, right, "another button pressed after");
        carried.program_sees(clicking(0), false);
        let again = carried.program_sees(clicking(left), false);
        assert_eq!(again.mouse.buttons, left, "a new click");
        // A click on the menu bar, with no screen shown.
        carried.program_sees(clicking(0), false);
        carried.took_mouse(left);
        let on_bar = carried.program_sees(clicking(left), false);
        assert_eq!(on_bar.mouse.buttons, 0);
        // One released before the frame leaves nothing behind.
        carried.program_sees(clicking(0), false);
        carried.took_mouse(left);
        carried.program_sees(clicking(0), false);
        let next = carried.program_sees(clicking(left), false);
        assert_eq!(next.mouse.buttons, left);
    }

    #[test]
    fn a_key_held_when_a_screen_goes_reads_as_let_go_until_it_is() {
        const ENTER: u8 = 0x28;
        const SPACE: u8 = 0x2c;
        const SHIFT: u32 = 1 << 1;
        let typing = |keys: &[u8], modifiers| {
            let mut state = State::default();
            for &key in keys {
                state.set_key(key, true);
            }
            state.modifiers = modifiers;
            state
        };
        let mut carried = Carried::default();
        carried.program_sees(typing(&[ENTER], SHIFT), true);
        let closed = carried.program_sees(typing(&[ENTER], SHIFT), false);
        assert_eq!((closed.keys, closed.modifiers), ([0; 4], 0));
        let held = carried.program_sees(typing(&[ENTER, SPACE], SHIFT), false);
        assert_eq!(held.keys, typing(&[SPACE], 0).keys, "a key pressed after");
        assert_eq!(held.modifiers, 0);
        carried.program_sees(typing(&[SPACE], 0), false);
        let again = carried.program_sees(typing(&[ENTER, SPACE], SHIFT), false);
        assert_eq!(again, typing(&[ENTER, SPACE], SHIFT), "pressed again");
    }

    #[test]
    fn a_stick_pushed_for_a_screen_waits_until_it_is_let_go() {
        let tilted = |y| {
            let mut state = State::default();
            state.pads[0].sticks[0] = (0.0, y);
            state
        };
        let mut carried = Carried::default();
        carried.program_sees(tilted(-1.0), true);
        carried.program_sees(tilted(-1.0), false);
        let held = carried.program_sees(tilted(-1.0), false);
        assert_eq!(held.pads[0].sticks[0], (0.0, 0.0));
        carried.program_sees(tilted(0.0), false);
        let again = carried.program_sees(tilted(-1.0), false);
        assert_eq!(again.pads[0].sticks[0], (0.0, -1.0));
    }

    fn pad_event(button: Button, down: bool) -> Event {
        let (timestamp, which) = (0, 7.into());
        match down {
            true => Event::GamepadButtonDown {
                timestamp,
                which,
                button,
            },
            false => Event::GamepadButtonUp {
                timestamp,
                which,
                button,
            },
        }
    }

    #[test]
    fn a_button_taps_its_bit_as_the_swap_makes_it() {
        let mut triggers = [false; 2];
        // The right button is A; swapped, the bottom one is.
        for (swap, pressed) in [(false, Button::East), (true, Button::South)] {
            for down in [true, false] {
                let mut event = pad_event(pressed, down);
                swap_event(&mut event, swap);
                let tap = pad_tap(&event, 2, &mut triggers);
                assert_eq!(tap, Some((Tap::Buttons(2, A_BUTTON), down)), "swap {swap}");
            }
        }
        // Select, Start and Home have no bit: the frontend has them.
        for button in [Button::Back, Button::Start, Button::Guide] {
            assert_eq!(pad_tap(&pad_event(button, true), 0, &mut triggers), None);
        }
    }

    #[test]
    fn a_trigger_taps_once_each_way_past_its_threshold() {
        let mut triggers = [false; 2];
        let mut tap = |axis, value| {
            let event = Event::GamepadAxisMotion {
                timestamp: 0,
                which: 7.into(),
                axis,
                value,
            };
            pad_tap(&event, 1, &mut triggers)
        };
        let zr = Tap::Buttons(1, 1 << 11);
        assert_eq!(tap(Axis::TriggerRight, TRIGGER), None, "at the threshold");
        assert_eq!(tap(Axis::TriggerRight, TRIGGER + 1), Some((zr, true)));
        assert_eq!(tap(Axis::TriggerRight, i16::MAX), None, "still down");
        assert_eq!(
            tap(Axis::TriggerLeft, i16::MAX).map(|t| t.0),
            Some(Tap::Buttons(1, 1 << 10))
        );
        assert_eq!(tap(Axis::TriggerRight, 0), Some((zr, false)));
        assert_eq!(tap(Axis::TriggerRight, 0), None);
        assert_eq!(tap(Axis::LeftX, i16::MAX), None, "a stick taps nothing");
    }

    fn key_event(key: Scancode, down: bool, repeat: bool, which: u32) -> Event {
        let (timestamp, window_id, keycode, keymod, raw) = (0, 1, None, Mod::NOMOD, 0);
        let scancode = Some(key);
        match down {
            true => Event::KeyDown {
                timestamp,
                window_id,
                keycode,
                scancode,
                keymod,
                repeat,
                which,
                raw,
            },
            false => Event::KeyUp {
                timestamp,
                window_id,
                keycode,
                scancode,
                keymod,
                repeat,
                which,
                raw,
            },
        }
    }

    #[test]
    fn a_key_taps_itself_and_its_button_unless_it_repeats() {
        let keys = KeyButtons::default();
        let z = Tap::Key(Scancode::Z as i32 as u8);
        let a = Tap::Buttons(0, A_BUTTON);
        for down in [true, false] {
            let event = key_event(Scancode::Z, down, false, 3);
            assert_eq!(
                key_taps(&event, Some(&keys)),
                [Some((z, down)), Some((a, down))]
            );
            // Without the keyboard as a controller, the key alone.
            assert_eq!(key_taps(&event, None), [Some((z, down)), None]);
        }
        // The system's repeat of a held key, and the bench's keys, press
        // nothing.
        let repeat = key_event(Scancode::Z, true, true, 3);
        assert_eq!(key_taps(&repeat, Some(&keys)), [None, None]);
        let bench = key_event(Scancode::Z, true, false, BENCH_KEYBOARD);
        assert_eq!(key_taps(&bench, Some(&keys)), [None, None]);
        // A key with no button, and one the program reads for itself.
        let enter = key_event(Scancode::Return, true, false, 3);
        assert_eq!(
            key_taps(&enter, Some(&keys)),
            [Some((Tap::Key(0x28), true)), None]
        );
        let mut reserved = KeyButtons::default();
        reserved.update(read("B=BUTTON(0):K=KEYBOARD(29,2)"));
        let event = key_event(Scancode::Z, true, false, 3);
        assert_eq!(key_taps(&event, Some(&reserved)), [Some((z, true)), None]);
    }

    #[test]
    fn the_frame_a_screen_closes_in_takes_no_taps_either() {
        let mut carried = Carried::default();
        carried.program_sees(holding(0), false);
        assert!(!carried.blanked());
        carried.program_sees(holding(A_BUTTON), true);
        assert!(carried.blanked());
        // The B that closed it came in the frame after.
        carried.program_sees(holding(0), false);
        assert!(carried.blanked());
        carried.program_sees(holding(0), false);
        assert!(!carried.blanked());
    }

    fn read(source: &str) -> KeysRead {
        use sb_core::vm::{Status, Vm};
        let mut rt = sb_runtime::Runtime::for_tests(sb_runtime::font::Font::blank());
        let mut vm = Vm::new(sb_core::compile(source, &rt).unwrap());
        while !matches!(vm.run(&mut rt, 100_000).unwrap(), Status::Ended) {
            rt.begin_frame();
        }
        rt.input.take_keys_read()
    }

    fn held(key: Scancode) -> impl Fn(Scancode) -> bool {
        move |k| k == key
    }

    #[test]
    fn a_key_presses_its_button_for_a_program_that_only_reads_buttons() {
        let mut keys = KeyButtons::default();
        keys.update(read("B=BUTTON(0)"));
        assert_eq!(keys.buttons(held(Scancode::A)), A_KEY_BUTTON);
    }

    /// A romaji input program reads INKEY$ for the letter and #B_RLEFT for
    /// delete in the same frame, so that a press of A typed nothing.
    #[test]
    fn typing_keeps_the_a_key_from_its_button() {
        let mut keys = KeyButtons::default();
        keys.update(read("B=BUTTON(0):K$=INKEY$()"));
        assert_eq!(keys.buttons(held(Scancode::A)), 0);
        assert!(keys.all_reserved());
    }

    #[test]
    fn keyboard_reserves_only_the_key_it_asks_about() {
        let mut keys = KeyButtons::default();
        keys.update(read("B=BUTTON(0):K=KEYBOARD(4,2)"));
        assert_eq!(keys.buttons(held(Scancode::A)), 0);
        assert_eq!(keys.buttons(held(Scancode::S)), S_KEY_BUTTON);
        assert!(!keys.all_reserved());
    }

    /// A game with a name entry gets its keys back once that is over.
    #[test]
    fn keys_come_back_once_the_program_stops_reading_them() {
        let mut keys = KeyButtons::default();
        keys.update(read("K$=INKEY$()"));
        let nothing = KeysRead::default();
        for _ in 1..KEY_RESERVED_FRAMES {
            keys.update(nothing);
            assert_eq!(keys.buttons(held(Scancode::A)), 0);
        }
        keys.update(nothing);
        assert_eq!(keys.buttons(held(Scancode::A)), A_KEY_BUTTON);
    }

    #[test]
    fn a_pointer_is_kept_on_smilebasic_4s_display() {
        let mut m = Mouse::default();
        place_mouse(&mut m, (10, 20), (400, 240), (-5, 800));
        assert_eq!(m.display, (0, 719));
        place_mouse(&mut m, (10, 20), (400, 240), (1280, -1));
        assert_eq!(m.display, (1279, 0));
        place_mouse(&mut m, (10, 20), (400, 240), (640, 360));
        assert_eq!(m.display, (640, 360));
    }
}
