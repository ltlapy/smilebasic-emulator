use super::game_list::{
    BIG_ICON, BODY_TOP, GameList, MAIN, Memory, Outcome, PROGRAMS_HINTS, PROJECTS_HINTS,
    TITLE_LINES,
};
use super::pause_menu::{
    Choice, MENU_HINTS, MenuSettings, PauseMenu, SETTINGS, VERSION_GAP, filter_name,
};
use super::welcome::{WELCOME_LINES, Welcome, Welcomed};
use super::*;
use crate::windows::projects::{ERROR, usable};
use sb_runtime::commands::env::ICON_SIZE;
use sb_runtime::settings::Settings;
use sb_runtime::storage::Storage;
use sdl3::gamepad::Button;
use sdl3::keyboard::Keycode;
use std::path::PathBuf;

/// A fresh folder under the system temp directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("sb-simple-ui-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Projects named `GAME0` and up, with a MAIN.PRG in the even ones
/// and two other programs in each.
fn storage(tmp: &TempDir, projects: usize) -> Storage {
    let s = Storage::new(tmp.0.clone());
    for i in 0..projects {
        let name = format!("GAME{i:02}");
        s.create_project(&name).unwrap();
        let mut files = vec!["EDIT.PRG", "LEVELS.PRG"];
        if i % 2 == 0 {
            files.push(MAIN);
        }
        for file in files {
            let path = tmp.0.join(&name).join(format!("T{file}"));
            std::fs::write(path, "?1\n").unwrap();
        }
    }
    s
}

/// UI sizes from the smallest handled to the largest expected, with the
/// Medium sizes on 640x480 and 1280x720.
const SIZES: [(u32, u32); 7] = [
    (320, 240),
    (427, 320),
    (640, 360),
    (640, 480),
    (854, 480),
    (960, 540),
    (1280, 720),
];

const NORMAL: SimpleUiSize = SimpleUiSize::Normal;
const MEDIUM: SimpleUiSize = SimpleUiSize::Medium;
const LARGE: SimpleUiSize = SimpleUiSize::Large;

#[test]
fn the_ui_keeps_whole_pixels() {
    let ui_size = |out| super::ui_size(out, NORMAL);
    assert_eq!(ui_size((640, 480)), (640, 480));
    assert_eq!(ui_size((1920, 1080)), (960, 540));
    assert_eq!(ui_size((1280, 720)), (1280, 720));
    assert_eq!(ui_size((2560, 1440)), (853, 480));
    // Below the line count, a UI pixel is still one screen pixel.
    assert_eq!(ui_size((320, 240)), (320, 240));
    let box_of = |r: FRect| (r.x, r.y, r.w, r.h);
    assert_eq!(
        box_of(display_rect((640, 480), (640, 480), NORMAL)),
        (0.0, 0.0, 640.0, 480.0)
    );
    assert_eq!(
        box_of(display_rect((960, 540), (1920, 1080), NORMAL)),
        (0.0, 0.0, 1920.0, 1080.0)
    );
    // An odd output loses part of a pixel rather than its whole scale.
    let r = display_rect(ui_size((2560, 1441)), (2560, 1441), NORMAL);
    assert_eq!(box_of(r), (0.5, 0.0, 2559.0, 1440.0));
}

#[test]
fn large_doubles_the_scale_down_to_320x240() {
    for (out, normal, large) in [
        ((640, 480), (640, 480), (320, 240)),
        ((1280, 720), (1280, 720), (640, 360)),
        ((1920, 1080), (960, 540), (480, 270)),
        // No smaller than the smallest UI the screens are laid out for.
        ((480, 272), (480, 272), (480, 272)),
        ((320, 240), (320, 240), (320, 240)),
        ((960, 544), (960, 544), (480, 272)),
    ] {
        assert_eq!(ui_size(out, NORMAL), normal, "{out:?}");
        assert_eq!(ui_size(out, LARGE), large, "{out:?}");
        // Both fill the output the same way, so the program screen
        // keeps its place.
        let place = |size| {
            let r = display_rect(ui_size(out, size), out, size);
            (r.x, r.y, r.w, r.h)
        };
        assert_eq!(place(NORMAL), place(LARGE), "{out:?}");
    }
    assert_eq!(ui_halves((640, 480), LARGE), 4);
    assert_eq!(ui_halves((1920, 1080), LARGE), 8);
}

#[test]
fn medium_is_one_and_a_half_times_normal() {
    for (out, halves, medium) in [
        // 1.5 times: 24-pixel text on a 640x480 display.
        ((640, 480), 3, (427, 320)),
        ((1280, 720), 3, (854, 480)),
        ((800, 480), 3, (534, 320)),
        ((960, 544), 3, (640, 363)),
        // 4.5 times, where the Normal scale is 3.
        ((2560, 1440), 9, (569, 320)),
        // Where the Normal scale is even, 1.5 times it is whole.
        ((1920, 1080), 6, (640, 360)),
        // No smaller than 320x240: the same as Normal.
        ((480, 272), 2, (480, 272)),
        ((320, 240), 2, (320, 240)),
    ] {
        assert_eq!(ui_halves(out, MEDIUM), halves, "{out:?}");
        let ui = ui_size(out, MEDIUM);
        assert_eq!(ui, medium, "{out:?}");
        assert!(ui.0 >= SMALLEST_UI.0 && ui.1 >= SMALLEST_UI.1);
        let r = display_rect(ui, out, MEDIUM);
        let scale = halves as f32 / 2.0;
        if halves % 2 == 1 {
            // At the corner, scaled the same both ways, covering the
            // output and past it by less than a UI pixel.
            assert_eq!((r.x, r.y), (0.0, 0.0), "{out:?}");
            assert_eq!((r.w / ui.0 as f32, r.h / ui.1 as f32), (scale, scale));
            for (shown, out) in [(r.w, out.0), (r.h, out.1)] {
                assert!(shown >= out as f32 && shown < out as f32 + scale);
            }
        } else {
            // A whole scale, laid out the same way as Normal and Large.
            let whole = (out.0 / ui.0).min(out.1 / ui.1);
            assert_eq!(r.w, (ui.0 * whole) as f32, "{out:?}");
        }
    }
    // Between Normal and Large, on outputs where the three differ.
    for out in [(640, 480), (1280, 720), (2560, 1440)] {
        let [n, m, l] = SimpleUiSize::ALL.map(|size| ui_halves(out, size));
        assert!(n < m && m < l, "{out:?}");
    }
}

/// The corner notices: the Normal scale at Normal and Medium, and the
/// Medium scale at Large, at the bottom right corner of the UI.
#[test]
fn notices_are_a_size_smaller() {
    let scale = |out, size| {
        let (ui, r) = notice_place(out, size);
        (ui, r.w / ui.0 as f32)
    };
    for (out, normal, large) in [
        ((640, 480), ((640, 480), 1.0), ((427, 320), 1.5)),
        ((1280, 720), ((1280, 720), 1.0), ((854, 480), 1.5)),
        ((1920, 1080), ((960, 540), 2.0), ((640, 360), 3.0)),
        // When all the UI sizes are the same, the notices are too.
        ((320, 240), ((320, 240), 1.0), ((320, 240), 1.0)),
    ] {
        assert_eq!(scale(out, NORMAL), normal, "{out:?}");
        assert_eq!(scale(out, MEDIUM), normal, "{out:?}");
        assert_eq!(scale(out, LARGE), large, "{out:?}");
        // The bottom right corner matches that of the UI, within a
        // screen pixel.
        for size in SimpleUiSize::ALL {
            let (_, r) = notice_place(out, size);
            let ui = display_rect(ui_size(out, size), out, size);
            let corner = |r: FRect| (r.x + r.w, r.y + r.h);
            let (a, b) = (corner(r), corner(ui));
            assert!((a.0 - b.0).abs() <= 1.0 && (a.1 - b.1).abs() <= 1.0);
        }
    }
    // Where the Large scale is below the Medium scale, for example on
    // a tall output, the notices use the Large UI.
    let out = (800, 960);
    assert!(ui_halves(out, LARGE) < ui_halves(out, MEDIUM));
    assert_eq!(notice_place(out, LARGE).0, ui_size(out, LARGE));
}

#[test]
fn auto_smooths_a_smaller_screen_and_keeps_pixels_sharp_otherwise() {
    let auto = |mode: &ScreenMode, shown| screen_filter(SimpleUiFilter::Auto, mode, shown);
    // 0.5x, 1x, 1.6x and 2x on a 640x480 display.
    assert_eq!(
        auto(&ScreenMode::new(1280, 720), (640.0, 360.0)),
        Filter::Bilinear
    );
    assert_eq!(
        auto(&ScreenMode::new(640, 360), (640.0, 360.0)),
        Filter::Nearest
    );
    let small = ScreenMode::new(400, 240);
    assert_eq!(auto(&small, (640.0, 384.0)), Filter::SmartNearest);
    assert_eq!(
        auto(&ScreenMode::new(320, 240), (640.0, 480.0)),
        Filter::Nearest
    );
    // The frame counts, which XSCREEN's sampling makes larger.
    let sampled = ScreenMode { sample: 2, ..small };
    assert_eq!(auto(&sampled, (640.0, 384.0)), Filter::Bilinear);
    // Pixels made wider by an aspect ratio are not whole.
    let wide = ScreenMode {
        aspect: Some(2.0),
        ..ScreenMode::new(320, 240)
    };
    assert_eq!(auto(&wide, (640.0, 320.0)), Filter::SmartNearest);
    // The other choices ignore the scale, and Program takes the filter
    // of XSCREEN.
    for (choice, filter) in [
        (SimpleUiFilter::PixelArt, Filter::SmartNearest),
        (SimpleUiFilter::Bilinear, Filter::Bilinear),
        (SimpleUiFilter::Nearest, Filter::Nearest),
    ] {
        for (mode, shown) in [(small, (640.0, 384.0)), (small, (400.0, 240.0))] {
            assert_eq!(screen_filter(choice, &mode, shown), filter);
        }
    }
    let mode_1 = ScreenMode {
        filter: Filter::SmartNearest,
        ..small
    };
    let program = |mode| screen_filter(SimpleUiFilter::Xscreen, mode, (640.0, 384.0));
    assert_eq!(program(&mode_1), Filter::SmartNearest);
    assert_eq!(program(&small), Filter::Bilinear);
}

#[test]
fn select_and_a_open_the_menu_select_and_start_quit_and_start_alone_is_plus() {
    let mut keys = Hotkeys::default();
    assert!(!keys.a_down(true, false));
    assert_eq!(keys.start_down(true, false), Start::Plus);
    assert!(keys.start_up(), "its release is the + button's");
    assert!(keys.a_down(true, true));
    assert_eq!(keys.start_down(true, true), Start::Quit);
    // Its release is not a release of the + button, even when Select
    // is released first.
    assert!(!keys.start_up());
    assert!(!keys.a_down(true, false));
    assert_eq!(keys.start_down(true, false), Start::Plus);
    assert!(keys.start_up());
    // On the desktop, Select changes nothing.
    assert!(!keys.a_down(false, true));
    assert_eq!(keys.start_down(false, true), Start::Plus);
    assert!(keys.start_up());
}

fn menu_settings() -> MenuSettings {
    MenuSettings::of(&Settings::default())
}

fn menu(running: bool, program: bool, restart: bool, size: (u32, u32)) -> PauseMenu {
    PauseMenu::new(running, program, restart, menu_settings(), size)
}

/// The rows `actions` and the settings under the divider.
fn rows_of(actions: &[Choice]) -> Vec<Option<Choice>> {
    let settings = [None].into_iter().chain(SETTINGS.map(Some));
    actions.iter().copied().map(Some).chain(settings).collect()
}

#[test]
fn the_pause_menu_offers_what_applies() {
    let running = menu(true, true, true, (640, 480));
    let all = [Choice::Resume, Choice::Restart, Choice::List, Choice::Quit];
    assert_eq!(running.rows, rows_of(&all));
    assert_eq!(running.label(Choice::Resume), "Resume");
    let unknown = menu(true, true, false, (640, 480));
    let actions = [Choice::Resume, Choice::List, Choice::Quit];
    assert_eq!(unknown.rows, rows_of(&actions));
    let list = menu(false, false, true, (640, 480));
    assert_eq!(list.rows, rows_of(&[Choice::Resume, Choice::Quit]));
    assert_eq!(list.label(Choice::Resume), "Close");
    for choice in SETTINGS {
        assert!(choice.is_setting());
        assert!(list.value(choice).is_some());
    }
    assert_eq!(list.value(Choice::Quit), None);
}

#[test]
fn the_pause_menu_answers_the_pad_and_keys() {
    let mut menu = menu(true, true, true, (640, 480));
    assert_eq!(menu.pad(Button::DPadUp), None);
    assert_eq!(menu.pad(Button::DPadRight), None, "not on a setting");
    assert_eq!(menu.pad(Button::East), Some(Choice::Resume));
    menu.pad(Button::DPadDown);
    assert_eq!(menu.pad(Button::East), Some(Choice::Restart));
    menu.pad(Button::DPadDown);
    menu.pad(Button::DPadDown);
    assert_eq!(menu.key(Keycode::Return), Some(Choice::Quit));
    // Down goes past the divider, and no further than the last.
    menu.pad(Button::DPadDown);
    assert_eq!(menu.focused(), Choice::Filter);
    for _ in 0..5 {
        menu.pad(Button::DPadDown);
    }
    assert_eq!(menu.focused(), Choice::Vsync);
    for _ in 0..5 {
        menu.key(Keycode::Up);
    }
    assert_eq!(menu.focused(), Choice::Quit, "back over the divider");
    // B and Esc close, regardless of where the focus is.
    assert_eq!(menu.pad(Button::South), Some(Choice::Resume));
    assert_eq!(menu.key(Keycode::Escape), Some(Choice::Resume));
    assert_eq!(menu.pad(Button::North), None);
    assert_eq!(menu.settings(), menu_settings(), "unchanged");
}

/// The menu with the focus on `choice`.
fn focused_on(mut menu: PauseMenu, choice: Choice) -> PauseMenu {
    while menu.focused() != choice {
        menu.key(Keycode::Down);
    }
    menu
}

#[test]
fn the_screen_filter_steps_both_ways_and_round() {
    let mut menu = focused_on(menu(false, false, false, (640, 480)), Choice::Filter);
    assert_eq!(menu.pad(Button::DPadRight), Some(Choice::Filter));
    assert_eq!(menu.settings().filter, SimpleUiFilter::PixelArt);
    assert_eq!(menu.key(Keycode::Left), Some(Choice::Filter));
    assert_eq!(menu.pad(Button::DPadLeft), Some(Choice::Filter));
    assert_eq!(menu.settings().filter, SimpleUiFilter::Xscreen, "round");
    // A steps forward, and the menu stays open.
    assert_eq!(menu.pad(Button::East), Some(Choice::Filter));
    assert_eq!(menu.settings().filter, SimpleUiFilter::Auto);
    let names: Vec<&str> = (0..5)
        .map(|_| {
            menu.key(Keycode::Right);
            filter_name(menu.settings().filter)
        })
        .collect();
    assert_eq!(names, ["Pixel art", "Smooth", "Sharp", "Program", "Auto"]);
}

#[test]
fn ui_size_and_the_swap_step_as_the_filter_does() {
    let mut menu = focused_on(menu(true, true, true, (640, 480)), Choice::UiSize);
    assert_eq!(menu.pad(Button::DPadRight), Some(Choice::UiSize));
    assert_eq!(menu.settings().ui_size, MEDIUM);
    assert_eq!(menu.value(Choice::UiSize), Some("Medium"));
    assert_eq!(menu.pad(Button::East), Some(Choice::UiSize));
    assert_eq!(menu.settings().ui_size, LARGE);
    assert_eq!(menu.pad(Button::East), Some(Choice::UiSize));
    assert_eq!(menu.settings().ui_size, NORMAL, "round");
    assert_eq!(menu.key(Keycode::Left), Some(Choice::UiSize));
    assert_eq!(menu.value(Choice::UiSize), Some("Large"));
    assert_eq!(menu.key(Keycode::Left), Some(Choice::UiSize));
    assert_eq!(menu.value(Choice::UiSize), Some("Medium"));
    assert_eq!(menu.key(Keycode::Right), Some(Choice::UiSize));
    menu.key(Keycode::Down);
    for (step, on) in [(Button::East, true), (Button::DPadLeft, false)] {
        assert_eq!(menu.pad(step), Some(Choice::Swap));
        assert_eq!(menu.settings().swap, on);
    }
    assert_eq!(menu.pad(Button::DPadRight), Some(Choice::Swap));
    assert_eq!(menu.value(Choice::Swap), Some("On"));
    // Frame skip is off, which keeps the frames, until turned on.
    menu.key(Keycode::Down);
    assert_eq!(menu.value(Choice::FrameSkip), Some("Off"));
    assert_eq!(menu.pad(Button::DPadLeft), Some(Choice::FrameSkip));
    assert_eq!(menu.value(Choice::FrameSkip), Some("On"));
    // Presents wait for vsync until turned off.
    menu.key(Keycode::Down);
    assert_eq!(menu.value(Choice::Vsync), Some("On"));
    assert_eq!(menu.pad(Button::East), Some(Choice::Vsync));
    assert_eq!(menu.value(Choice::Vsync), Some("Off"));
    assert!(!menu.settings().vsync);
    // The changes go into the settings, and nothing else changes.
    let mut settings = Settings::default();
    menu.settings().apply(&mut settings);
    let changed = Settings {
        simple_ui_size: LARGE,
        swap_ab_xy: true,
        skip_frames: true,
        vsync: false,
        ..Settings::default()
    };
    assert_eq!(settings, changed);
    assert_eq!(MenuSettings::of(&changed), menu.settings());
}

#[test]
fn the_pause_menu_fits_a_small_screen() {
    for size in SIZES {
        for (running, program, restart) in [(true, true, true), (false, false, false)] {
            let mut menu = menu(running, program, restart, size);
            let f = menu.frame();
            assert!(f.x + f.w <= size.0 && f.y + f.h <= size.1, "{f:?}");
            // The window stays clear of the hints.
            assert!(f.y + f.h <= size.1 - LINE, "{size:?}");
            let shown = menu.shown_rows();
            let last = menu.item(f, shown - 1);
            assert!(last.y + last.h + PAD <= f.y + f.h);
            // Every row comes into view as the focus moves down, and the
            // divider shows with the first setting.
            for _ in 0..menu.rows.len() {
                let at = menu.focus;
                assert!(menu.scroll <= at && at < menu.scroll + shown, "{size:?}");
                if menu.focused() == Choice::Filter {
                    assert!(menu.scroll < at, "the divider shows");
                }
                let mut fb = Framebuffer::new(size.0, size.1);
                menu.draw(&mut fb, &Font::blank());
                menu.key(Keycode::Down);
            }
            let all_shown = shown == menu.rows.len();
            assert_eq!(menu.thumb(f).is_none(), all_shown, "{size:?}");
            // A value's arrows and place stay right of its label, and
            // left of the thumb.
            let (left, value, right) = PauseMenu::value_places(menu.item(f, 0));
            for choice in SETTINGS {
                assert!(left.x >= f.x + PAD + text_width(menu.label(choice)) + PAD);
            }
            assert!(value.x + value.w <= right.x && right.x + right.w < f.x + f.w);
            if let Some(thumb) = menu.thumb(f) {
                assert!(right.x + right.w <= thumb.x, "{size:?}");
            }
        }
    }
    // Everything shows at 640x480; the menu over a program scrolls at
    // 320x240.
    let big = menu(true, true, true, (640, 480));
    assert_eq!(big.shown_rows(), big.rows.len());
    let small = menu(true, true, true, (320, 240));
    assert!(small.shown_rows() < small.rows.len());
}

#[test]
fn the_version_shows_right_of_the_title_and_clear_of_it() {
    for size in SIZES.into_iter().chain([(274, 240), (200, 240)]) {
        for running in [true, false] {
            let menu = menu(running, running, running, size);
            let f = menu.frame();
            let title = menu.title_place(f);
            let Some(version) = &menu.version else {
                // Only where the menu is too narrow for it.
                assert!(size.0 < 274, "{size:?}");
                continue;
            };
            assert!(version.starts_with(sb_runtime::VERSION), "{version}");
            let r = PauseMenu::version_place(f, version);
            // Inside the frame, on the title's row above the first
            // row, and clear of the title.
            assert!(r.x > f.x + 1 && r.x + r.w + PAD <= f.x + f.w, "{size:?}");
            assert!(r.y >= f.y + PAD && r.y + r.h <= menu.item(f, 0).y);
            assert!(r.x >= title.x + title.w + VERSION_GAP, "{size:?}");
            assert!(r.h < title.h, "smaller than the title");
            let mut fb = Framebuffer::new(size.0, size.1);
            menu.draw(&mut fb, &Font::blank());
        }
    }
    // The build options come after the version where they fit; a
    // version without a commit leaves room for them.
    let menu = menu(true, true, true, (640, 480));
    let f = menu.frame();
    let title = menu.title_place(f);
    let room = |text: &str| PauseMenu::version_place(f, text).x >= title.x + title.w + VERSION_GAP;
    assert!(room("0.1.0 unchecked-vars"));
    assert!(!room("0.1.0+abc1234 unchecked-vars"));
}

#[test]
fn the_screens_lay_out_at_each_size_on_640x480() {
    let tmp = TempDir::new("each-size");
    let s = storage(&tmp, 30);
    for (size, ui, rows) in [
        (NORMAL, (640, 480), 17),
        (MEDIUM, (427, 320), 10),
        (LARGE, (320, 240), 7),
    ] {
        assert_eq!(ui_size((640, 480), size), ui);
        let list = GameList::new(&s, ui, &Memory::default());
        assert_eq!(list.view.rows(), rows, "{size:?}");
        // The pause menu shows every row down to Medium.
        let menu = menu(true, true, true, ui);
        let all = menu.shown_rows() == menu.rows.len();
        assert_eq!(all, size != LARGE, "{size:?}");
        // The welcome screen wraps no line, with the name large.
        let welcome = Welcome::new(ui);
        assert_eq!(welcome.lines.len(), WELCOME_LINES.len(), "{size:?}");
        assert!(welcome.big_title && welcome.text_height() <= ui.1);
        // The hints keep the Menu hint.
        assert!(hints_shown(ui.0, &PROJECTS_HINTS) >= 3, "{size:?}");
    }
}

#[test]
fn a_new_size_keeps_the_focus_in_sight() {
    let mut menu = focused_on(menu(true, true, true, (640, 480)), Choice::Swap);
    assert_eq!(menu.scroll, 0);
    menu.set_size((320, 240));
    assert!(menu.focus < menu.scroll + menu.shown_rows() && menu.scroll > 0);
    menu.set_size((640, 480));
    assert_eq!(menu.scroll, 0);
}

#[test]
fn the_welcome_screen_takes_whichever_button_is_pressed_as_a() {
    for swap in [false, true] {
        // The right one as A turns the setting off; the bottom one
        // turns it on. Either is read by its place, regardless of how
        // the setting mapped it.
        for (placed, swapped) in [(Button::East, false), (Button::South, true)] {
            let mut w = Welcome::new((640, 480));
            let button = crate::input::controls::face(placed, swap);
            w.pad_down(button, swap);
            assert_eq!(w.pad_up(button, swap), Welcomed::Continue(Some(swapped)));
        }
    }
    // Enter continues and leaves the setting unchanged.
    let w = Welcome::new((640, 480));
    assert_eq!(w.key(Keycode::Return), Welcomed::Continue(None));
    assert_eq!(w.key(Keycode::KpEnter), Welcomed::Continue(None));
    assert_eq!(w.key(Keycode::Escape), Welcomed::Stay);
}

#[test]
fn the_welcome_screen_ignores_other_buttons_and_ones_held_before() {
    let mut w = Welcome::new((640, 480));
    // Held when the screen appeared: only the release is seen.
    assert_eq!(w.pad_up(Button::East, false), Welcomed::Stay);
    for other in [Button::North, Button::West, Button::DPadDown, Button::Start] {
        w.pad_down(other, false);
        assert_eq!(w.pad_up(other, false), Welcomed::Stay, "{other:?}");
    }
    // Two pressed together: the first counts, on its release.
    w.pad_down(Button::South, false);
    w.pad_down(Button::East, false);
    assert_eq!(w.pad_up(Button::East, false), Welcomed::Stay);
    assert_eq!(
        w.pad_up(Button::South, false),
        Welcomed::Continue(Some(true))
    );
}

#[test]
fn the_welcome_screen_fits_a_small_screen() {
    for size in SIZES {
        let w = Welcome::new(size);
        assert!(w.text_height() <= size.1, "{size:?}");
        let room = size.0 - 2 * PAD;
        assert!(w.lines.iter().chain(&w.note).all(|l| text_width(l) <= room));
        // The name is large on all of them, 320 pixels across too.
        assert!(w.big_title, "{size:?}");
        let mut fb = Framebuffer::new(size.0, size.1);
        w.draw(&mut fb, &Font::blank());
    }
    let mut w = Welcome::new((320, 240));
    assert_eq!(w.lines.len(), WELCOME_LINES.len(), "no line wraps");
    w.set_size((200, 240));
    assert!(w.lines.len() > WELCOME_LINES.len());
    assert!(!w.big_title);
}

#[test]
fn hints_that_do_not_fit_are_left_out() {
    assert_eq!(hints_shown(640, &PROJECTS_HINTS), 4);
    assert_eq!(hints_shown(640, &PROGRAMS_HINTS), 4);
    assert_eq!(hints_shown(640, &MENU_HINTS), 3);
    // The menu's hint is the last to go.
    assert_eq!(hints_shown(320, &PROJECTS_HINTS), 3);
    assert_eq!(hints_shown(0, &PROJECTS_HINTS), 0);
}

fn run(project: &str, file: &str) -> Outcome {
    Outcome::Run {
        project: project.to_string(),
        file: file.to_string(),
    }
}

#[test]
fn a_runs_main_or_shows_the_programs() {
    let tmp = TempDir::new("run");
    let s = storage(&tmp, 3);
    let mut list = GameList::new(&s, (640, 480), &Memory::default());
    assert_eq!(list.games.len(), 3, "the workspace has no programs");
    assert_eq!(list.pad(Button::East, &s), run("GAME00", MAIN));
    assert_eq!(list.mode_id(), 0);
    // No MAIN.PRG: its programs.
    list.pad(Button::DPadDown, &s);
    assert_eq!(list.pad(Button::East, &s), Outcome::Stay);
    assert_eq!(list.mode_id(), 1);
    assert_eq!(list.counter, "1/2");
    list.pad(Button::DPadDown, &s);
    assert_eq!(list.pad(Button::East, &s), run("GAME01", "LEVELS.PRG"));
    // B goes back to the projects, where it was.
    assert_eq!(list.pad(Button::South, &s), Outcome::Stay);
    assert_eq!((list.mode_id(), list.selected), (0, 1));
    assert_eq!(list.pad(Button::South, &s), Outcome::Stay);
    assert_eq!(list.mode_id(), 0);
    // X shows the programs of one with a MAIN.PRG too.
    list.pad(Button::DPadUp, &s);
    list.pad(Button::North, &s);
    assert_eq!(list.programs.as_ref().unwrap().files.len(), 3);
    assert_eq!(list.key(Keycode::Tab, &s), Outcome::Stay);
    assert_eq!(list.mode_id(), 0);
}

#[test]
fn l_and_r_move_a_page_and_the_list_scrolls() {
    let tmp = TempDir::new("page");
    let s = storage(&tmp, 40);
    let mut list = GameList::new(&s, (640, 480), &Memory::default());
    let rows = list.view.rows();
    assert_eq!(rows, 17, "rows at 640x480");
    assert_eq!(list.view.thumb(0, 40).map(|r| r.y), Some(BODY_TOP));
    list.pad(Button::RightShoulder, &s);
    assert_eq!(list.selected, rows);
    assert_eq!(list.scroll, 1, "the selection stays shown");
    for _ in 0..3 {
        list.pad(Button::RightShoulder, &s);
    }
    assert_eq!(list.selected, 39, "no further than the last");
    assert_eq!(list.counter, "40/40");
    // The thumb is at the end of its track.
    let thumb = list.view.thumb(list.scroll, 40).unwrap();
    assert_eq!(thumb.y + thumb.h, list.view.list.y + list.view.list.h);
    list.pad(Button::DPadDown, &s);
    assert_eq!(list.selected, 39);
    list.pad(Button::LeftShoulder, &s);
    assert_eq!(list.selected, 39 - rows);
    list.key(Keycode::Home, &s);
    assert_eq!((list.selected, list.scroll), (0, 0));
    list.pad(Button::DPadUp, &s);
    assert_eq!(list.selected, 0);
    // More rows on a taller UI, fewer on a smaller one, and the
    // selection still shows.
    list.key(Keycode::End, &s);
    for (size, more) in [((1280, 720), true), ((320, 240), false)] {
        list.set_size(size);
        assert_eq!(list.view.rows() > rows, more);
        assert!(list.scroll <= 39 && 39 < list.scroll + list.view.rows());
    }
}

#[test]
fn the_thumb_shows_only_when_the_rows_do_not_all_fit() {
    let tmp = TempDir::new("thumb");
    let s = storage(&tmp, 5);
    let list = GameList::new(&s, (640, 480), &Memory::default());
    assert_eq!(list.view.thumb(0, 5), None);
    let r = list.view.thumb(0, 34).unwrap();
    assert_eq!(r.h, list.view.list.h / 2);
    // Clear of the rows and of the info.
    assert!(r.x >= list.view.list.x + list.view.list.w);
    assert!(r.x + r.w <= list.view.pane.x);
}

#[test]
fn the_list_comes_back_where_it_ran_from() {
    let tmp = TempDir::new("memory");
    let s = storage(&tmp, 4);
    let mut list = GameList::new(&s, (640, 480), &Memory::default());
    list.pad(Button::DPadDown, &s);
    list.pad(Button::DPadDown, &s);
    let memory = list.memory();
    let back = GameList::new(&s, (640, 480), &memory);
    assert_eq!((back.selected, back.mode_id()), (2, 0));
    list.pad(Button::North, &s);
    list.pad(Button::DPadDown, &s);
    let memory = list.memory();
    let back = GameList::new(&s, (640, 480), &memory);
    assert_eq!(back.mode_id(), 1);
    assert_eq!(back.programs.as_ref().unwrap().selected, 1);
    assert_eq!(back.counter, "2/3");
    // When the project has been deleted since then, the list starts at
    // the top.
    std::fs::remove_dir_all(tmp.0.join("GAME02")).unwrap();
    let back = GameList::new(&s, (640, 480), &memory);
    assert_eq!((back.selected, back.mode_id()), (0, 0));
}

#[test]
fn the_parts_follow_the_ui_size() {
    let tmp = TempDir::new("sizes");
    let s = storage(&tmp, 30);
    for size in SIZES {
        let mut list = GameList::new(&s, size, &Memory::default());
        let v = &list.view;
        let (w, h) = size;
        // The rows, the gap with the thumb, the pane, side by side.
        assert_eq!(v.list.x + v.list.w + PAD, v.pane.x, "{size:?}");
        assert_eq!(v.pane.x + v.pane.w + PAD, w, "{size:?}");
        assert!(v.pane.w >= BIG_ICON + 2 * PAD, "{size:?}");
        // Between the bars.
        assert!(v.list.y >= LINE && v.list.y + v.list.h <= h - LINE);
        assert!(v.pane.y + v.pane.h <= h - LINE);
        // At least the lines of the title and the folder name fit below
        // the icon.
        let folder_bottom = v.title_top() + (TITLE_LINES as u32 + 1) * LINE;
        assert!(folder_bottom + PAD <= v.pane.y + v.pane.h, "{size:?}");
        let mut fb = Framebuffer::new(w, h);
        list.draw(&mut fb, &Font::blank());
        // The programs take the whole width, except for the thumb.
        list.pad(Button::North, &s);
        let v = &list.view;
        assert_eq!(v.list.x + v.list.w + PAD, w);
        list.draw(&mut fb, &Font::blank());
    }
}

#[test]
fn titles_descriptions_and_icons_fit_their_places() {
    let tmp = TempDir::new("meta");
    let s = storage(&tmp, 2);
    let mut icon = vec![0; ICON_SIZE * ICON_SIZE];
    icon[0] = 0xFF12_3456_u32 as i32;
    // A line to wrap, and more lines than any pane has room for.
    let mut long = "A long description of a game that goes on and on.".to_string();
    for i in 0..20 {
        long.push_str(&format!("\nLine {i:02}"));
    }
    let meta = sb_runtime::commands::env::Meta {
        // As long as a title gets, in full-width characters.
        title: "宇宙".repeat(12).encode_utf16().collect(),
        description: long.encode_utf16().collect(),
        icon,
        ..Default::default()
    };
    for (name, bytes) in sb_runtime::commands::env::meta_files(&meta).unwrap() {
        s.write_file_in("GAME00", name, &bytes).unwrap();
    }
    for size in SIZES {
        let mut list = GameList::new(&s, size, &Memory::default());
        let view = &list.view;
        let room = view.pane.w - 2 * PAD;
        // The row cuts it below 960 wide, and from 427 the info has
        // it all.
        let title = &view.titles[0];
        assert_eq!(title.ends_with('~'), size.0 < 960, "{title}");
        assert!(text_width(title) + 2 * PAD <= view.list.w);
        let info = &view.infos[0];
        let whole = info.title.concat() == "宇宙".repeat(12);
        // Two lines of twelve where they fit, from 427 wide.
        assert_eq!(whole, room >= 12 * CHAR, "{:?}", info.title);
        assert_eq!(whole, size.0 >= 427, "{:?}", info.title);
        assert!(info.title.len() <= TITLE_LINES);
        let lines = info.title.iter().chain(&info.about);
        assert!(lines.clone().all(|l| text_width(l) <= room), "{size:?}");
        let bottom = view.about_top(info.title.len()) + info.about.len() as u32 * LINE;
        assert!(info.about.is_empty() || bottom + PAD <= view.pane.y + view.pane.h);
        if let Some(last) = info.about.last() {
            assert!(last.ends_with('~'), "{last}");
        }
        let mut fb = Framebuffer::new(size.0, size.1);
        list.draw(&mut fb, &Font::blank());
        // The icon's first pixel, twice its size.
        let at = view.icon_place();
        for (x, y) in [(at.x, at.y), (at.x + 1, at.y + 1)] {
            assert_eq!(fb.get(x, y).map(|p| p & 0xFF_FFFF), Some(0x12_3456));
        }
        assert_ne!(
            fb.get(at.x + 2, at.y).map(|p| p & 0xFF_FFFF),
            Some(0x12_3456)
        );
        // A project with no icon still has a place for it.
        list.pad(Button::DPadDown, &s);
        assert_eq!(list.view.infos[1].letter, "G");
        list.draw(&mut fb, &Font::blank());
        assert_eq!(fb.get(at.x, at.y), Some(SEPARATOR));
    }
    // At 640x480, the description has nine lines below a title of
    // two, and ten below one.
    let list = GameList::new(&s, (640, 480), &Memory::default());
    assert_eq!(list.view.infos[0].about.len(), 9);
    let mut meta = meta;
    meta.title = "SHORT".encode_utf16().collect();
    for (name, bytes) in sb_runtime::commands::env::meta_files(&meta).unwrap() {
        s.write_file_in("GAME00", name, &bytes).unwrap();
    }
    let list = GameList::new(&s, (640, 480), &Memory::default());
    assert_eq!(list.view.infos[0].about.len(), 10);
}

#[test]
fn the_workspace_comes_last_with_programs_and_bad_names_do_not_run() {
    let tmp = TempDir::new("workspace");
    let s = storage(&tmp, 1);
    std::fs::create_dir_all(tmp.0.join("@WORKSPACE")).unwrap();
    std::fs::write(tmp.0.join("@WORKSPACE").join("TMAIN.PRG"), "?1\n").unwrap();
    std::fs::create_dir_all(tmp.0.join("bad name")).unwrap();
    let mut list = GameList::new(&s, (640, 480), &Memory::default());
    let names: Vec<&str> = list.games.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names.last(), Some(&""), "{names:?}");
    assert_eq!(list.view.infos.last().unwrap().folder, "[WORKSPACE]");
    list.key(Keycode::End, &s);
    assert_eq!(list.key(Keycode::Return, &s), run("", MAIN));
    if let Some(bad) = list.games.iter().position(|g| !usable(&g.name)) {
        let info = &list.view.infos[bad];
        assert_eq!(info.folder_color, ERROR);
        assert!(info.folder.ends_with("(rename to use)"), "{}", info.folder);
        list.select(bad);
        assert!(matches!(list.key(Keycode::Return, &s), Outcome::Notice(_)));
        assert_eq!(list.mode_id(), 0);
    }
}

#[test]
fn an_empty_list_says_so() {
    let tmp = TempDir::new("empty");
    let s = Storage::new(tmp.0.clone());
    let mut list = GameList::new(&s, (640, 480), &Memory::default());
    assert!(list.games.is_empty());
    assert_eq!(list.pad(Button::East, &s), Outcome::Stay);
    assert_eq!(list.pad(Button::DPadDown, &s), Outcome::Stay);
    assert_eq!(list.counter, "");
    let mut fb = Framebuffer::new(640, 480);
    list.draw(&mut fb, &Font::blank());
}
