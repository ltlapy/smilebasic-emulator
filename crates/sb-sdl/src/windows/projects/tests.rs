use super::menu::popup_item;
use super::*;
use crate::ui::{BACKGROUND, text_width};
use crate::windows::project_ui::BIG_ICON;
use sb_runtime::Framebuffer;
use sb_runtime::font::Font;
use sb_runtime::graphics::image;
use sb_runtime::runtime::SLOTS;
use sb_runtime::storage::meta::{ICON_SIZE, Meta, TITLE_CHARS};
use sdl3::gamepad::Button as Pad;
use std::path::PathBuf;

/// A fresh folder under the system temp directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("sb-projects-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn create_and_switch() {
    let tmp = TempDir::new("create");
    let mut s = Storage::new(tmp.0.clone());
    let mut m = ProjectManager::new(&s, (1280, 720));
    assert_eq!(m.projects, [""]);
    assert!(!m.enabled(Button::Switch), "already in the workspace");
    m.click(m.button(Button::ProjectMore).center(), &mut s, &[]);
    let Mode::Menu(popup) = &m.mode else {
        panic!("a menu")
    };
    assert_eq!(popup.items, PROJECT_MORE);
    let new = popup_item(m.frame(), popup, 0);
    assert_eq!(m.click(new.center(), &mut s, &[]), Outcome::Stay);
    assert!(matches!(m.mode, Mode::Name(_)));
    m.text("game");
    assert_eq!(m.key(Keycode::Return, &mut s, &[]), Outcome::Stay);
    assert_eq!(m.projects, ["", "GAME"]);
    assert_eq!(m.selected_name(), "GAME");
    assert_eq!(
        m.key(Keycode::Return, &mut s, &[]),
        Outcome::Switched("GAME".to_string())
    );
    assert_eq!(s.project(), "GAME");
}

#[test]
fn bad_names_are_refused() {
    let tmp = TempDir::new("bad");
    let mut s = Storage::new(tmp.0.clone());
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.press(Button::New, &mut s, &[]);
    m.text("a/b");
    m.key(Keycode::Return, &mut s, &[]);
    let Mode::Name(name) = &m.mode else {
        panic!("the name box stays open")
    };
    assert!(name.message.is_some());
    m.key(Keycode::Escape, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Browse));
    assert_eq!(m.projects, [""]);
}

#[test]
fn unsaved_slots_ask_before_switching() {
    let tmp = TempDir::new("unsaved");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[1]);
    assert_eq!(m.key(Keycode::Return, &mut s, &[1]), Outcome::Stay);
    assert!(matches!(m.mode, Mode::Ask(_, Pending::Switch(..))));
    // The question starts on Cancel.
    m.key(Keycode::Return, &mut s, &[1]);
    assert_eq!(s.project(), "");
    m.key(Keycode::Return, &mut s, &[1]);
    m.key(Keycode::Left, &mut s, &[1]);
    assert_eq!(
        m.key(Keycode::Return, &mut s, &[1]),
        Outcome::Switched("GAME".to_string())
    );
}

#[test]
fn hand_copied_folders_are_renamed_to_switch() {
    let tmp = TempDir::new("copied");
    let mut s = Storage::new(tmp.0.clone());
    std::fs::create_dir_all(tmp.0.join("my game")).unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[]);
    assert_eq!(m.key(Keycode::Return, &mut s, &[]), Outcome::Stay);
    let Mode::Name(name) = &m.mode else {
        panic!("asks for a new name")
    };
    assert_eq!(name.text, "MY_GAME");
    assert_eq!(
        m.key(Keycode::Return, &mut s, &[]),
        Outcome::Switched("MY_GAME".to_string())
    );
}

#[test]
fn delete_asks_first() {
    let tmp = TempDir::new("delete");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("A").unwrap();
    s.create_project("B").unwrap();
    s.set_project("B").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    assert_eq!(m.selected_name(), "B");
    m.key(Keycode::Up, &mut s, &[]);
    m.key(Keycode::Delete, &mut s, &[]);
    m.key(Keycode::Return, &mut s, &[]);
    assert_eq!(m.projects, ["", "A", "B"], "Cancel is the default");
    m.key(Keycode::Delete, &mut s, &[]);
    m.key(Keycode::Left, &mut s, &[]);
    m.key(Keycode::Return, &mut s, &[]);
    assert_eq!(m.projects, ["", "B"]);
    assert!(!tmp.0.join("A").exists());

    // Deleting the current project goes back to the workspace.
    m.key(Keycode::End, &mut s, &[]);
    m.key(Keycode::Delete, &mut s, &[]);
    m.key(Keycode::Left, &mut s, &[]);
    m.key(Keycode::Return, &mut s, &[]);
    assert_eq!(s.project(), "");
    assert_eq!(m.current, "");
}

#[test]
fn export_and_import() {
    let tmp = TempDir::new("transfer");
    let mut s = Storage::new(tmp.0.join("projects"));
    s.create_project("GAME").unwrap();
    s.set_project("GAME").unwrap();
    s.write(
        sb_runtime::storage::FileKind::Txt,
        "MAIN.PRG",
        b"?1\n",
        None,
    )
    .unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    let out = tmp.0.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let Outcome::ChooseFolder(export) = m.press(Button::Export, &mut s, &[]) else {
        panic!("asks for a folder")
    };
    assert_eq!(export, Transfer::Export("GAME".to_string()));
    m.folder_chosen(export.clone(), out.clone(), &s);
    assert!(out.join("GAME/TMAIN.PRG").is_file());
    assert!(matches!(m.mode, Mode::Browse));

    // A second export asks before replacing.
    m.folder_chosen(export, out.clone(), &s);
    assert!(matches!(m.mode, Mode::Ask(_, Pending::Export(..))));
    m.key(Keycode::Escape, &mut s, &[]);

    assert_eq!(
        m.press(Button::Import, &mut s, &[]),
        Outcome::ChooseFolder(Transfer::Import)
    );
    m.folder_chosen(Transfer::Import, out.join("GAME"), &s);
    let Mode::Name(name) = &m.mode else {
        panic!("asks for a name")
    };
    assert_eq!(name.text, "GAME");
    m.key(Keycode::Return, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Name(_)), "GAME is taken");
    m.text("2");
    m.key(Keycode::Return, &mut s, &[]);
    assert_eq!(m.selected_name(), "GAME2");
    let files: Vec<String> = m.files.iter().map(File::label).collect();
    assert_eq!(files, ["TXT:MAIN.PRG"]);
}

#[test]
fn load_to_and_run() {
    use sb_runtime::storage::FileKind;
    let tmp = TempDir::new("open");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Txt, "A.PRG", b"?1", None).unwrap();
    s.write(FileKind::Dat, "D", b"", None).unwrap();
    s.create_project("GAME").unwrap();
    s.set_project("GAME").unwrap();
    s.write(FileKind::Txt, MAIN, b"?2", None).unwrap();
    s.set_project("").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    assert!(!m.enabled(Button::LoadTo) && !m.enabled(Button::RunFile));
    assert!(!m.enabled(Button::Run), "the workspace has no MAIN.PRG");

    // Tab moves to the files; DAT files cannot be loaded.
    m.key(Keycode::Tab, &mut s, &[]);
    assert_eq!(m.selected_program(), Some("A.PRG"));
    m.key(Keycode::Down, &mut s, &[]);
    assert!(!m.enabled(Button::LoadTo));
    m.key(Keycode::Up, &mut s, &[]);
    m.key(Keycode::Return, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Slot(0)));
    let open = Open {
        file: "A.PRG".to_string(),
        slot: 2,
        run: false,
        home: false,
    };
    assert_eq!(
        m.key(Keycode::_2, &mut s, &[]),
        Outcome::Open {
            switched: None,
            open: open.clone()
        }
    );
    // Over unsaved changes, it asks first.
    m.key(Keycode::Return, &mut s, &[2]);
    m.key(Keycode::_2, &mut s, &[2]);
    assert!(matches!(m.mode, Mode::Ask(_, Pending::Open(_))));
    m.key(Keycode::Left, &mut s, &[2]);
    assert_eq!(
        m.key(Keycode::Return, &mut s, &[2]),
        Outcome::Open {
            switched: None,
            open
        }
    );

    // Run runs the project's MAIN.PRG, switching to it first.
    m.key(Keycode::Tab, &mut s, &[]);
    m.key(Keycode::Down, &mut s, &[]);
    assert_eq!(m.selected_name(), "GAME");
    assert!(m.enabled(Button::Run));
    let at = m.button(Button::Run).center();
    assert_eq!(
        m.click(at, &mut s, &[]),
        Outcome::Open {
            switched: Some("GAME".to_string()),
            open: Open {
                file: MAIN.to_string(),
                slot: 0,
                run: true,
                home: true,
            }
        }
    );
    assert_eq!(s.project(), "GAME");
}

#[test]
fn long_file_lists_scroll() {
    use sb_runtime::storage::FileKind;
    let tmp = TempDir::new("scroll");
    let mut s = Storage::new(tmp.0.clone());
    for i in 0..60 {
        s.write(FileKind::Dat, &format!("D{i:02}"), b"", None)
            .unwrap();
    }
    let mut m = ProjectManager::new(&s, (1280, 720));
    let rows = m.file_rows();
    assert!(rows < 60);
    m.mouse_move(m.files_rect().center());
    m.wheel(3);
    assert_eq!((m.file_scroll, m.scroll), (3, 0));
    m.wheel(100);
    assert_eq!(m.file_scroll, 60 - rows);
    m.key(Keycode::Tab, &mut s, &[]);
    assert_eq!(m.file_scroll, 0, "the selection is kept in view");
    m.key(Keycode::End, &mut s, &[]);
    assert_eq!(m.file_selected, Some(59));
    assert_eq!(m.file_scroll, 60 - rows);
}

#[test]
fn the_layout_follows_the_mockup() {
    let tmp = TempDir::new("layout");
    let s = Storage::new(tmp.0.clone());
    let mut m = ProjectManager::new(&s, (1280, 720));
    let f = m.frame();
    assert_eq!((f.w, f.h), (1200, 672));
    let (list, info, files) = (m.list(), m.info_rect(), m.files_rect());
    assert_eq!(list.w, LIST_WIDTH);
    assert_eq!(m.row(0).h, 48);
    assert!(m.rows() >= 11);
    // The info area over the files, beside the projects.
    assert_eq!((info.y, info.h), (m.top(), INFO_HEIGHT));
    assert!(info.x > list.x + list.w);
    assert!(files.y > info.y + info.h + LINE, "the toolbar between");
    assert_eq!(files.x + files.w, info.x + info.w);
    assert!(m.file_rows() >= 16);
    assert!(list.y + list.h <= f.y + f.h && files.y + files.h <= f.y + f.h);
    // Each toolbar in a row at the right of its column, above its list.
    let rows = [
        (&PROJECT_TOOLBAR, list, "Projects"),
        (&FILE_TOOLBAR, files, "Files (999)"),
    ];
    for (row, column, heading) in rows {
        for pair in row.windows(2) {
            let (a, b) = (m.button(pair[0]), m.button(pair[1]));
            assert!(a.x + a.w < b.x && a.y == b.y, "{pair:?}");
        }
        let (first, last) = (m.button(row[0]), m.button(row[2]));
        assert_eq!(last.x + last.w, column.x + column.w);
        assert!(first.x > column.x + text_width(heading));
        assert!(last.y + last.h < column.y);
    }
    assert_eq!(m.button(Button::View), m.button(Button::RunFile));
    let toggle = m.button(Button::Toggle);
    assert!(info.contains(toggle.center()));
    assert_eq!(
        toggle.x + toggle.w + PAD + 2,
        info.x + info.w,
        "bottom right"
    );
    let close = m.button(Button::Close);
    assert!(close.x + close.w <= f.x + f.w && close.y < list.y);
    let last = m.slot_button(SLOTS - 1);
    assert!(last.x + last.w < m.slot_button(SLOTS).x);

    // Expanded, it covers most of the files; its fields fit.
    m.expanded = true;
    let info = m.info_rect();
    assert_eq!(info.h, INFO_EXPANDED);
    assert!(info.y + info.h > files.y && info.y + info.h < files.y + files.h);
    let toggle = m.button(Button::Toggle);
    assert_eq!(toggle.y + toggle.h + PAD + 2, info.y + info.h);
    let remove = m.button(Button::RemoveIcon);
    assert!(remove.y + remove.h < toggle.y);
    let change = m.button(Button::ChangeIcon);
    assert!(change.x + change.w < remove.x);
    let save = m.button(Button::Save);
    assert!(save.y + save.h < m.field_rect(Field::Title).y);
    let description = m.field_rect(Field::Description);
    assert!(description.y + description.h < remove.y);
    assert!(description.x + description.w <= info.x + info.w);
    let preview = m.preview_rect();
    assert!(preview.x + preview.w < toggle.x);
}

#[test]
fn double_click_switches_and_closes() {
    let tmp = TempDir::new("double");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    let current = m.row(0).center();
    assert_eq!(m.click(current, &mut s, &[]), Outcome::Stay);
    assert_eq!(m.double_click(current, &mut s, &[]), Outcome::Close);
    let game = m.row(1).center();
    assert_eq!(m.click(game, &mut s, &[]), Outcome::Stay);
    assert_eq!(
        m.double_click(game, &mut s, &[]),
        Outcome::Switched("GAME".to_string())
    );
}

#[test]
fn double_clicks_count_on_one_project_only() {
    let tmp = TempDir::new("double-two");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("A").unwrap();
    s.create_project("B").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    let (a, b) = (m.row(1).center(), m.row(2).center());
    // A, then B quickly: a click on B, not a double click.
    assert_eq!(m.click(a, &mut s, &[]), Outcome::Stay);
    assert_eq!(m.double_click(b, &mut s, &[]), Outcome::Stay);
    assert_eq!(m.selected_name(), "B");
    // A third click on B is its second.
    assert_eq!(
        m.double_click(b, &mut s, &[]),
        Outcome::Switched("B".to_string())
    );
    // A button between the two clicks breaks them up too.
    let mut m = ProjectManager::new(&s, (1280, 720));
    let a = m.row(1).center();
    m.click(m.button(Button::ProjectMore).center(), &mut s, &[]);
    m.mode = Mode::Browse;
    assert_eq!(m.double_click(a, &mut s, &[]), Outcome::Stay);
    assert_eq!(m.selected_name(), "A");
}

#[test]
fn rows_show_titles_and_icons() {
    let tmp = TempDir::new("meta");
    let s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    s.create_project("PLAIN").unwrap();
    let mut icon = vec![0; ICON_SIZE * ICON_SIZE];
    icon[0] = 0xFF12_3456_u32 as i32;
    let meta = sb_runtime::storage::meta::Meta {
        title: "Space game".encode_utf16().collect(),
        icon,
        ..Default::default()
    };
    for (name, bytes) in sb_runtime::storage::meta::meta_files(&meta).unwrap() {
        s.write_file_in("GAME", name, &bytes).unwrap();
    }
    let m = ProjectManager::new(&s, (1280, 720));
    let game = &m.listed[1];
    assert_eq!(game.title, "Space game");
    assert_eq!(game.icon.as_ref().unwrap().pixels[0], 0xFF12_3456);
    let plain = &m.listed[2];
    assert_eq!(plain.title, "PLAIN");
    assert!(plain.icon.is_none());
    assert_eq!(m.listed[0].title, "[WORKSPACE]");
    // Two lines of text per row.
    assert_eq!(m.row(1).h, 2 * LINE);
    let mut fb = Framebuffer::new(1280, 720);
    m.draw(&mut fb, &Font::blank(), false);
    let r = m.row(1);
    let at = (r.x + PAD, r.y + (ROW - ICON_SIZE as u32) / 2);
    assert_eq!(fb.get(at.0, at.1).map(|p| p & 0xFF_FFFF), Some(0x12_3456));
    // The title starts a few pixels after the icon.
    assert_eq!(
        ProjectManager::title_x(r),
        r.x + PAD + ICON_SIZE as u32 + ICON_GAP
    );
}

#[test]
fn the_info_area_shows_the_icon_at_twice_its_size() {
    let tmp = TempDir::new("big");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    // One pixel at (1, 0), so that its square starts at (2, 0).
    let mut icon = vec![0; ICON_SIZE * ICON_SIZE];
    icon[1] = 0xFF12_3456_u32 as i32;
    let meta = sb_runtime::storage::meta::Meta {
        icon,
        ..Default::default()
    };
    for (name, bytes) in sb_runtime::storage::meta::meta_files(&meta).unwrap() {
        s.write_file_in("GAME", name, &bytes).unwrap();
    }
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[]);
    assert_eq!(BIG_ICON, 80);
    let at = m.big_icon_rect();
    assert_eq!((at.w, at.h), (2 * ICON_SIZE as u32, 2 * ICON_SIZE as u32));
    let mut fb = Framebuffer::new(1280, 720);
    m.draw(&mut fb, &Font::blank(), false);
    let rgb = |x, y| fb.get(at.x + x, at.y + y).map(|p| p & 0xFF_FFFF);
    for (x, y) in [(2, 0), (3, 0), (2, 1), (3, 1)] {
        assert_eq!(rgb(x, y), Some(0x12_3456), "({x}, {y})");
    }
    assert_ne!(rgb(1, 0), Some(0x12_3456));
    assert_ne!(rgb(4, 0), Some(0x12_3456));
    // The collapsed area keeps its height: the icon and the
    // description's line under it fit above its bottom, left of the
    // expand button.
    let info = m.info_rect();
    assert_eq!(info.h, INFO_HEIGHT);
    let description_bottom = at.y + BIG_ICON + PAD + LINE;
    assert!(description_bottom <= info.y + info.h - 2 - PAD);
    // Expanded, the fields still fit above the expand button.
    m.key(Keycode::Space, &mut s, &[]);
    let icon_row = m.field_rect(Field::Change);
    assert!(icon_row.y + icon_row.h <= m.button(Button::Toggle).y);
}

#[test]
fn the_current_project_is_tinted_and_marked() {
    let tmp = TempDir::new("current");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("A").unwrap();
    s.create_project("B").unwrap();
    s.set_project("B").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    assert_eq!(m.projects, ["", "A", "B"]);
    let pixel = |m: &ProjectManager, i: usize, (x, y): (u32, u32)| {
        let mut fb = Framebuffer::new(1280, 720);
        m.draw(&mut fb, &Font::blank(), false);
        let r = m.row(i);
        fb.get(r.x + x, r.y + y).unwrap()
    };
    // Past the bar and the icon, under the text.
    let body = (PAD + ICON_SIZE as u32 + 2, ROW - 3);
    let bar = (3, ROW / 2);
    // The current project opens selected: the selection color, with
    // the bar at the far left.
    assert_eq!(m.selected_name(), "B");
    assert_eq!(pixel(&m, 2, body), HIGHLIGHT);
    assert_eq!(pixel(&m, 2, bar), CURRENT_BAR);
    // Selecting another leaves it tinted and still marked; the other
    // project has neither.
    m.select_name("A", &s);
    assert_eq!(pixel(&m, 1, body), HIGHLIGHT);
    assert_ne!(pixel(&m, 1, bar), CURRENT_BAR);
    assert_eq!(pixel(&m, 2, body), CURRENT_TINT);
    assert_eq!(pixel(&m, 2, bar), CURRENT_BAR);
    assert_ne!(pixel(&m, 0, body), CURRENT_TINT);
    // The tint differs from both selection colors and from the color of
    // the buttons.
    for other in [HIGHLIGHT, BORDER, BACKGROUND | 0xFF00_0000] {
        assert_ne!(CURRENT_TINT, other);
    }
}

#[test]
fn files_are_copied_and_deleted() {
    let tmp = TempDir::new("files");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Txt, "A.PRG", b"?1", None).unwrap();
    s.write(FileKind::Dat, "D", b"", None).unwrap();
    s.create_project("GAME").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    let label = |m: &ProjectManager| -> Vec<String> { m.files.iter().map(File::label).collect() };

    // Dragging a file onto a project copies it there.
    let a = m.file_row(0).center();
    m.click(a, &mut s, &[]);
    m.mouse_move((a.0 + 20, a.1));
    m.release(m.row(1).center(), &s);
    assert!(s.exists_in("GAME", FileKind::Txt, "A.PRG"));
    // Again, it asks before replacing.
    m.click(a, &mut s, &[]);
    m.mouse_move((a.0 + 20, a.1));
    m.release(m.row(1).center(), &s);
    assert!(matches!(m.mode, Mode::Ask(_, Pending::Copy { .. })));
    m.key(Keycode::Escape, &mut s, &[]);
    // A click without moving copies nothing.
    m.click(a, &mut s, &[]);
    m.release(m.row(1).center(), &s);
    assert!(matches!(m.mode, Mode::Browse));

    // Copy to... names the copy in the file list.
    m.press(Button::CopyTo, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Copy(..)));
    m.text("B.PRG");
    m.key(Keycode::Return, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Browse));
    assert_eq!(label(&m), ["TXT:A.PRG", "TXT:A.PRGB.PRG", "DAT:D"]);
    m.press(Button::CopyTo, &mut s, &[]);
    // Erasing the whole name, then once more, goes up to the projects.
    for _ in 0.."A.PRG".len() {
        m.key(Keycode::Backspace, &mut s, &[]);
    }
    m.text("B");
    m.key(Keycode::Return, &mut s, &[]);
    assert_eq!(label(&m), ["TXT:A.PRG", "TXT:A.PRGB.PRG", "TXT:B", "DAT:D"]);

    // A right click on a file opens its menu; Delete asks first.
    let d = m.file_row(3).center();
    m.right_click(d, &s);
    let Mode::Menu(popup) = &m.mode else {
        panic!("a menu")
    };
    assert_eq!(popup.items, FILE_MENU);
    assert!(!m.enabled(Button::LoadTo), "a DAT file");
    let at = FILE_MENU
        .iter()
        .position(|&b| b == Some(Button::DeleteFile));
    let delete = popup_item(m.frame(), popup, at.unwrap());
    m.click(delete.center(), &mut s, &[]);
    assert!(matches!(m.mode, Mode::Ask(_, Pending::DeleteFile(_))));
    m.key(Keycode::Left, &mut s, &[]);
    m.key(Keycode::Return, &mut s, &[]);
    assert!(!s.exists_in("", FileKind::Dat, "D"));
    assert_eq!(m.file_selected, Some(2), "the last one left");
}

#[test]
fn run_takes_the_selected_program() {
    let tmp = TempDir::new("run");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Txt, "A.PRG", b"?1", None).unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Tab, &mut s, &[]);
    assert_eq!(
        m.press(Button::RunFile, &mut s, &[]),
        Outcome::Open {
            switched: None,
            open: Open {
                file: "A.PRG".to_string(),
                slot: 0,
                run: true,
                home: false,
            }
        }
    );
}

#[test]
fn only_run_of_main_comes_home_and_the_manager_comes_back_as_left() {
    let tmp = TempDir::new("home");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Txt, "MAIN.PRG", b"?1", None).unwrap();
    s.write(FileKind::Txt, "A.PRG", b"?1", None).unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    let home = |o: Outcome| matches!(o, Outcome::Open { open, .. } if open.home);
    assert!(home(m.press(Button::Run, &mut s, &[])));
    m.key(Keycode::Tab, &mut s, &[]);
    m.key(Keycode::Down, &mut s, &[]);
    assert!(!home(m.press(Button::RunFile, &mut s, &[])));
    let left = m.memory();
    let back = ProjectManager::reopen(&s, (1280, 720), &left);
    assert_eq!(back.focus, Focus::Files);
    assert_eq!(back.file_selected, m.file_selected);
    assert_eq!(back.memory(), left);
}

#[test]
fn rereads_what_other_programs_changed() {
    let tmp = TempDir::new("reread");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    s.create_project("ZOO").unwrap();
    s.set_project("GAME").unwrap();
    s.write(FileKind::Txt, "B", b"", None).unwrap();
    s.set_project("").unwrap();
    let game = tmp.0.join("GAME");
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[]);
    m.key(Keycode::Tab, &mut s, &[]);
    assert_eq!(
        (m.selected_name(), m.selected_program()),
        ("GAME", Some("B"))
    );
    let names =
        |m: &ProjectManager| -> Vec<String> { m.files.iter().map(|f| f.name.clone()).collect() };

    std::fs::write(game.join("TA"), "?1").unwrap();
    std::fs::create_dir(tmp.0.join("ADDED")).unwrap();
    // The folders' modification times when the lists were read: nothing
    // to read again.
    m.read_at = FolderTimes {
        storage: s.changed_at(None),
        project: s.changed_at(Some("GAME")),
    };
    m.reread(&s, false);
    assert_eq!((m.projects.len(), names(&m)), (3, vec!["B".to_string()]));
    // Read before the change: both lists again, B still selected.
    m.read_at.project = Some(SystemTime::UNIX_EPOCH);
    m.reread(&s, false);
    assert_eq!(m.projects, ["", "ADDED", "GAME", "ZOO"]);
    assert_eq!(names(&m), ["A", "B"]);
    assert_eq!(
        (m.selected_name(), m.selected_program()),
        ("GAME", Some("B"))
    );
    assert_eq!(m.focus, Focus::Files);

    // A question waits, and the lists are read once it is answered.
    std::fs::remove_file(game.join("TB")).unwrap();
    m.press(Button::DeleteFile, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Ask(..)));
    m.reread(&s, true);
    assert_eq!(names(&m), ["A", "B"]);
    m.key(Keycode::Escape, &mut s, &[]);
    m.reread(&s, false);
    assert_eq!(names(&m), ["A"]);
    assert_eq!(m.selected_program(), Some("A"), "the row left");

    // The selected project gone: the one after it in its place.
    std::fs::remove_dir_all(&game).unwrap();
    m.reread(&s, true);
    assert_eq!(m.projects, ["", "ADDED", "ZOO"]);
    assert_eq!((m.selected_name(), m.focus), ("ZOO", Focus::Projects));
    assert!(m.files.is_empty());
}

/// A GRP file of `w` x `h` pixels, as SAVEG writes it (a PNG).
fn grp(w: usize, h: usize) -> Vec<u8> {
    let img = image::Image {
        width: w,
        height: h,
        pixels: vec![0xFF00_FF00; w * h],
    };
    image::encode_png(&img).unwrap()
}

#[test]
fn run_selected_turns_into_view() {
    let tmp = TempDir::new("view");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Txt, "A.PRG", b"?1\n?2\n", None).unwrap();
    s.write(FileKind::Dat, "D", b"", None).unwrap();
    s.write(FileKind::Grp, "G", &grp(8, 4), None).unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    // Nothing selected: Run selected, disabled.
    assert_eq!(m.file_action(), Button::RunFile);
    assert!(!m.enabled(Button::RunFile));
    let names = ["A.PRG", "D", "G"];
    let expected = [Button::RunFile, Button::View, Button::View];
    m.key(Keycode::Tab, &mut s, &[]);
    for (name, action) in names.into_iter().zip(expected) {
        assert_eq!(m.selected_file().unwrap().name, name);
        assert_eq!(m.file_action(), action, "{name}");
        assert!(m.enabled(action));
        m.key(Keycode::Down, &mut s, &[]);
    }
    // View opens the viewer over the window; Esc closes it.
    let view = m.button(Button::View).center();
    assert_eq!(m.click(view, &mut s, &[]), Outcome::Stay);
    assert!(matches!(m.mode, Mode::View(_)));
    let mut fb = Framebuffer::new(1280, 720);
    m.draw(&mut fb, &Font::blank(), false);
    m.key(Keycode::Escape, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Browse));
    // The menu's View shows a program too.
    m.key(Keycode::Home, &mut s, &[]);
    m.key(Keycode::Application, &mut s, &[]);
    let Mode::Menu(popup) = &m.mode else {
        panic!("the files' menu")
    };
    assert_eq!(popup.items, FILE_MORE);
    assert_eq!(popup.chosen, Some(0), "View, the first item");
    m.key(Keycode::Return, &mut s, &[]);
    assert!(matches!(m.mode, Mode::View(_)));
}

#[test]
fn the_info_follows_the_list_clicked_last() {
    let tmp = TempDir::new("info");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Txt, "A.PRG", b"OPTION STRICT\n\tVAR A\n", None)
        .unwrap();
    let data = sb_runtime::storage::sbfile::Data {
        dims: vec![2, 2],
        values: sb_runtime::storage::sbfile::DataValues::Int(vec![1, 2, 3, 4]),
    };
    let body = sb_runtime::storage::sbfile::data_body(&data);
    s.write(FileKind::Dat, "D", &body, None).unwrap();
    s.write(FileKind::Grp, "G", &grp(512, 256), None).unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    let Info::Project { summary, .. } = &m.info else {
        panic!("the project's info")
    };
    assert!(summary.starts_with("3 files, "), "{summary}");
    m.click(m.file_row(0).center(), &mut s, &[]);
    let Info::File { about, lines, .. } = &m.info else {
        panic!("the file's info")
    };
    assert_eq!(about, "2 lines");
    assert_eq!(lines, &["OPTION STRICT", "    VAR A"]);
    m.click(m.file_row(1).center(), &mut s, &[]);
    let Info::File { about, lines, .. } = &m.info else {
        panic!("the file's info")
    };
    assert_eq!(
        (about.as_str(), &lines[..]),
        ("int 2x2", &["1 2".into(), "3 4".into()][..])
    );
    m.click(m.file_row(2).center(), &mut s, &[]);
    let Info::File { about, picture, .. } = &m.info else {
        panic!("the file's info")
    };
    assert_eq!(about, "512x256");
    let p = picture.as_ref().unwrap();
    let room = m.preview_rect();
    assert!(p.w <= room.w && p.h <= room.h && p.w == 2 * p.h);
    // Expanded, the picture is larger.
    let small = p.w;
    m.key(Keycode::Space, &mut s, &[]);
    let Info::File { picture, .. } = &m.info else {
        panic!("the file's info")
    };
    assert!(picture.as_ref().unwrap().w > small);
    m.key(Keycode::Space, &mut s, &[]);
    // A click on a project shows it again.
    m.click(m.row(0).center(), &mut s, &[]);
    assert!(matches!(m.info, Info::Project { .. }));
    let mut fb = Framebuffer::new(1280, 720);
    m.draw(&mut fb, &Font::blank(), false);
}

#[test]
fn the_expanded_info_takes_the_files_input() {
    let tmp = TempDir::new("expand");
    let mut s = Storage::new(tmp.0.clone());
    for i in 0..30 {
        s.write(FileKind::Dat, &format!("D{i:02}"), b"", None)
            .unwrap();
    }
    s.create_project("GAME").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    let (low_file, toolbar) = (m.file_row(17).center(), m.button(Button::LoadTo).center());
    m.click(m.button(Button::Toggle).center(), &mut s, &[]);
    assert!(m.expanded && m.edit.is_some());
    assert_eq!(m.edit.as_ref().unwrap().focus, Some(Field::Title));
    // The files under it and beside it take no clicks, wheels or drags.
    m.click(low_file, &mut s, &[]);
    assert_eq!(m.file_selected, None);
    m.click(toolbar, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Browse));
    m.mouse_move(low_file);
    m.wheel(5);
    assert_eq!(m.file_scroll, 0);
    m.right_click(low_file, &s);
    assert!(matches!(m.mode, Mode::Browse));
    // The projects still do, and the info follows.
    m.click(m.row(1).center(), &mut s, &[]);
    assert_eq!(m.selected_name(), "GAME");
    assert_eq!(m.edit.as_ref().unwrap().project, "GAME");
    assert_eq!(m.edit.as_ref().unwrap().focus, None, "the keys on the list");
    // Esc collapses, then closes.
    assert_eq!(m.key(Keycode::Escape, &mut s, &[]), Outcome::Stay);
    assert!(!m.expanded && m.edit.is_none());
    m.click(low_file, &mut s, &[]);
    assert!(m.file_selected.is_none(), "GAME has no files");
    m.click(m.row(0).center(), &mut s, &[]);
    m.click(low_file, &mut s, &[]);
    assert_eq!(m.file_selected, Some(17));
    // Expanded over a file, the file list takes no keys.
    m.key(Keycode::Space, &mut s, &[]);
    assert!(m.expanded && m.edit.is_none());
    m.key(Keycode::Down, &mut s, &[]);
    assert_eq!(m.file_selected, Some(17));
    m.click(m.button(Button::Toggle).center(), &mut s, &[]);
    assert!(!m.expanded);
    assert_eq!(m.key(Keycode::Escape, &mut s, &[]), Outcome::Close);
}

#[test]
fn metadata_is_edited_and_saved() {
    let tmp = TempDir::new("meta-save");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    // SmileBASIC 4's own META is read until the emulator's files are
    // saved, and then it is deleted.
    let sb4 = sb_runtime::storage::transfer::export_meta(
        &Meta {
            title: "Old".encode_utf16().collect(),
            ..Meta::default()
        },
        sb_runtime::storage::sbfile::Date::now(),
    );
    s.write_file_in("GAME", "META", &sb4).unwrap();
    s.write_file_in("GAME", "G", &grp(80, 40)).unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[]);
    assert_eq!(m.listed[1].title, "Old");
    m.key(Keycode::Space, &mut s, &[]);
    assert!(!m.enabled(Button::Save));
    m.key(Keycode::End, &mut s, &[]);
    m.text(" Game!");
    m.key(Keycode::Return, &mut s, &[]);
    assert_eq!(m.edit.as_ref().unwrap().focus, Some(Field::Description));
    m.text("Line 1\n");
    m.key(Keycode::Return, &mut s, &[]);
    m.text("Line 2");
    assert!(m.enabled(Button::Save));
    // The arrows stay in the fields, not moving the project list.
    for key in [Keycode::Up, Keycode::Up, Keycode::Down, Keycode::PageDown] {
        m.key(key, &mut s, &[]);
    }
    assert!(matches!(m.mode, Mode::Browse));
    assert_eq!(m.selected_name(), "GAME");
    // An image file becomes the icon, fitted into its square.
    let image = tmp.0.join("GAME").join("G");
    m.folder_chosen(Transfer::Icon("GAME".into()), image, &s);
    let edit = m.edit.as_ref().unwrap();
    assert_eq!(edit.icon[10 * ICON_SIZE], 0xFF00_FF00_u32 as i32);
    assert_eq!(edit.icon[0], 0, "a margin above the wide image");
    // Leaving asks first; Cancel stays.
    m.key(Keycode::Escape, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Ask(_, Pending::Discard(_))));
    m.key(Keycode::Escape, &mut s, &[]);
    assert!(m.expanded && m.dirty());
    m.click(m.button(Button::Save).center(), &mut s, &[]);
    assert!(!m.dirty());
    let meta = project_meta("GAME", |name| s.read_file_in("GAME", name).ok());
    assert_eq!(String::from_utf16_lossy(&meta.title), "Old Game!");
    assert_eq!(
        String::from_utf16_lossy(&meta.description),
        "Line 1\n\nLine 2"
    );
    assert_eq!(meta.icon[10 * ICON_SIZE], 0xFF00_FF00_u32 as i32);
    assert!(!tmp.0.join("GAME").join("META").exists());
    assert_eq!(m.listed[1].title, "Old Game!");
    // Removing the icon, and dropping that change.
    m.click(m.button(Button::RemoveIcon).center(), &mut s, &[]);
    assert!(m.dirty() && !m.enabled(Button::RemoveIcon));
    m.key(Keycode::Escape, &mut s, &[]);
    m.key(Keycode::Left, &mut s, &[]);
    m.key(Keycode::Return, &mut s, &[]);
    assert!(!m.expanded, "discarded, then collapsed");
    let meta = project_meta("GAME", |name| s.read_file_in("GAME", name).ok());
    assert_ne!(meta.icon[10 * ICON_SIZE], 0);
    // A title is cut at SmileBASIC's limit.
    m.key(Keycode::Space, &mut s, &[]);
    m.text(&"x".repeat(100));
    assert_eq!(m.edit.as_ref().unwrap().title.text().len(), TITLE_CHARS);
}

#[test]
fn a_failed_metadata_save_keeps_meta() {
    let tmp = TempDir::new("meta-fail");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    s.write_file_in("GAME", "META", b"old").unwrap();
    std::fs::create_dir(tmp.0.join("GAME").join("@ICON.PNG")).unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[]);
    m.key(Keycode::Space, &mut s, &[]);
    m.text("x");
    m.click(m.button(Button::Save).center(), &mut s, &[]);
    assert!(m.status.as_ref().is_some_and(|(_, error)| *error));
    assert!(m.dirty());
    assert_eq!(s.read_file_in("GAME", "META").unwrap(), b"old");
}

#[test]
fn double_click_runs_a_project_with_a_main() {
    let tmp = TempDir::new("double-run");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    s.write_file_in("GAME", "TMAIN.PRG", b"?1").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    let game = m.row(1).center();
    m.click(game, &mut s, &[]);
    assert!(m.enabled(Button::Run));
    assert_eq!(
        m.double_click(game, &mut s, &[]),
        Outcome::Open {
            switched: Some("GAME".to_string()),
            open: Open {
                file: MAIN.to_string(),
                slot: 0,
                run: true,
                home: true,
            }
        }
    );
}

#[test]
fn menus_duplicate_and_rename() {
    let tmp = TempDir::new("menus");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    s.write_file_in("GAME", "TMAIN.PRG", b"?1").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[]);
    // The menu key opens the projects' menu on its first item, and the
    // keys skip the lines between groups.
    m.key(Keycode::Application, &mut s, &[]);
    let chosen = |m: &ProjectManager| match &m.mode {
        Mode::Menu(popup) => popup.chosen.and_then(|i| popup.items[i]),
        _ => None,
    };
    assert_eq!(chosen(&m), Some(Button::New));
    m.key(Keycode::Up, &mut s, &[]);
    assert_eq!(chosen(&m), Some(Button::Delete));
    m.key(Keycode::Up, &mut s, &[]);
    assert_eq!(chosen(&m), Some(Button::Export));
    m.key(Keycode::Up, &mut s, &[]);
    m.key(Keycode::Up, &mut s, &[]);
    assert_eq!(chosen(&m), Some(Button::Duplicate));
    m.key(Keycode::Return, &mut s, &[]);
    // Duplicate copies, then offers to rename the copy.
    assert!(s.exists_in("GAME2", FileKind::Txt, "MAIN.PRG"));
    let Mode::Name(name) = &m.mode else {
        panic!("asks for a name")
    };
    assert_eq!(name.text, "GAME2");
    for _ in 0..5 {
        m.key(Keycode::Backspace, &mut s, &[]);
    }
    m.text("copy");
    m.key(Keycode::Return, &mut s, &[]);
    assert_eq!(m.projects, ["", "COPY", "GAME"]);
    assert_eq!(m.selected_name(), "COPY");

    // Renaming a file, from the files' menu.
    m.key(Keycode::Tab, &mut s, &[]);
    m.click(m.button(Button::FileMore).center(), &mut s, &[]);
    let Mode::Menu(popup) = &m.mode else {
        panic!("a menu")
    };
    let at = FILE_MORE
        .iter()
        .position(|&b| b == Some(Button::RenameFile));
    let rename = popup_item(m.frame(), popup, at.unwrap());
    m.click(rename.center(), &mut s, &[]);
    let Mode::Name(name) = &m.mode else {
        panic!("asks for a name")
    };
    assert_eq!(name.text, "MAIN.PRG");
    m.key(Keycode::Backspace, &mut s, &[]);
    m.key(Keycode::Backspace, &mut s, &[]);
    m.key(Keycode::Backspace, &mut s, &[]);
    m.text("TXT");
    m.key(Keycode::Return, &mut s, &[]);
    assert!(s.exists_in("COPY", FileKind::Txt, "MAIN.TXT"));
    assert_eq!(m.selected_file().unwrap().name, "MAIN.TXT");
    assert_eq!(m.focus, Focus::Files);
    // F2 renames too.
    m.key(Keycode::F2, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Name(_)));
}

#[test]
fn a_controller_drives_the_window() {
    let tmp = TempDir::new("pad");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Txt, "A.PRG", b"?1", None).unwrap();
    s.write(FileKind::Dat, "B", b"", None).unwrap();
    s.create_project("GAME").unwrap();
    s.set_project("GAME").unwrap();
    s.write(FileKind::Txt, MAIN, b"?2", None).unwrap();
    s.set_project("").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.pad(Pad::DPadDown, &mut s, &[]);
    assert_eq!(m.selected_name(), "GAME");
    m.pad(Pad::DPadUp, &mut s, &[]);
    // X goes to the files and back.
    m.pad(Pad::North, &mut s, &[]);
    assert_eq!(m.focus, Focus::Files);
    m.pad(Pad::North, &mut s, &[]);
    assert_eq!(m.focus, Focus::Projects);
    m.pad(Pad::North, &mut s, &[]);
    assert_eq!(m.focus, Focus::Files);
    // A runs the selected program...
    let run = |file: &str| Outcome::Open {
        switched: None,
        open: Open {
            file: file.to_string(),
            slot: 0,
            run: true,
            home: false,
        },
    };
    assert_eq!(m.pad(Pad::East, &mut s, &[]), run("A.PRG"));
    // ...and views the other files.
    m.pad(Pad::DPadDown, &mut s, &[]);
    assert_eq!(m.selected_file().unwrap().name, "B");
    assert_eq!(m.pad(Pad::East, &mut s, &[]), Outcome::Stay);
    assert!(matches!(m.mode, Mode::View(_)));
    // In the viewer B goes back.
    m.pad(Pad::South, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Browse));
    // No button opens the list's menu; opened otherwise, A chooses in
    // it and B, L or R closes it.
    m.pad(Pad::Start, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Browse));
    m.key(Keycode::Application, &mut s, &[]);
    m.pad(Pad::LeftShoulder, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Browse));
    m.key(Keycode::Application, &mut s, &[]);
    m.pad(Pad::RightShoulder, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Browse));
    m.key(Keycode::Application, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Menu(_)));
    m.pad(Pad::South, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Browse));
    // L and R move a page; with two files that is to the ends.
    m.pad(Pad::RightShoulder, &mut s, &[]);
    assert_eq!(m.selected_file().unwrap().name, "B");
    m.pad(Pad::LeftShoulder, &mut s, &[]);
    assert_eq!(m.selected_file().unwrap().name, "A.PRG");
    m.pad(Pad::DPadDown, &mut s, &[]);
    m.pad(Pad::DPadUp, &mut s, &[]);
    m.key(Keycode::Application, &mut s, &[]);
    // The file menu starts on View.
    m.pad(Pad::East, &mut s, &[]);
    assert!(matches!(m.mode, Mode::View(_)));
    // On the project list, A runs MAIN.PRG, switching first; with no
    // MAIN.PRG it does nothing, because Run is disabled.
    m.mode = Mode::Browse;
    m.pad(Pad::North, &mut s, &[]);
    assert_eq!(m.focus, Focus::Projects);
    assert_eq!(m.pad(Pad::East, &mut s, &[]), Outcome::Stay);
    assert!(matches!(m.mode, Mode::Browse));
    m.pad(Pad::DPadDown, &mut s, &[]);
    assert_eq!(m.selected_name(), "GAME");
    assert_eq!(
        m.pad(Pad::East, &mut s, &[]),
        Outcome::Open {
            switched: Some("GAME".to_string()),
            open: Open {
                file: MAIN.to_string(),
                slot: 0,
                run: true,
                home: true,
            }
        }
    );
    // Over an unsaved title, A asks first, then runs.
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.pad(Pad::DPadDown, &mut s, &[]);
    m.pad(Pad::West, &mut s, &[]);
    m.pad(Pad::North, &mut s, &[]);
    assert!(m.in_field());
    m.text("X");
    while m.in_field() {
        m.pad(Pad::North, &mut s, &[]);
    }
    m.pad(Pad::East, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Ask(_, Pending::Discard(_))));
    m.pad(Pad::DPadLeft, &mut s, &[]);
    assert!(matches!(
        m.pad(Pad::East, &mut s, &[]),
        Outcome::Open {
            open: Open { run: true, .. },
            ..
        }
    ));
    // The keyboard's Enter still switches.
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Up, &mut s, &[]);
    assert_eq!(
        m.key(Keycode::Return, &mut s, &[]),
        Outcome::Switched("[WORKSPACE]".to_string())
    );
    // Y expands the info area, B collapses it, then closes.
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.pad(Pad::West, &mut s, &[]);
    assert!(m.expanded);
    m.pad(Pad::South, &mut s, &[]);
    assert!(!m.expanded);
    assert_eq!(m.pad(Pad::South, &mut s, &[]), Outcome::Close);
}

#[test]
fn f5_runs_the_selected_project() {
    let tmp = TempDir::new("f5");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Txt, "A.PRG", b"?1", None).unwrap();
    s.create_project("GAME").unwrap();
    s.set_project("GAME").unwrap();
    s.write(FileKind::Txt, MAIN, b"?2", None).unwrap();
    s.write(FileKind::Txt, "B.PRG", b"?3", None).unwrap();
    s.set_project("").unwrap();
    let main = Outcome::Open {
        switched: Some("GAME".to_string()),
        open: Open {
            file: MAIN.to_string(),
            slot: 0,
            run: true,
            home: true,
        },
    };
    // With no MAIN.PRG it does nothing, because Run is disabled.
    let mut m = ProjectManager::new(&s, (1280, 720));
    assert_eq!(m.key(Keycode::F5, &mut s, &[]), Outcome::Stay);
    assert!(matches!(m.mode, Mode::Browse));
    // On the project list it runs MAIN.PRG, switching first, the same
    // as A does.
    m.key(Keycode::Down, &mut s, &[]);
    assert_eq!(m.selected_name(), "GAME");
    assert_eq!(m.key(Keycode::F5, &mut s, &[]), main);
    // Back on the project list after the files, it still runs MAIN.PRG.
    s.set_project("").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[]);
    m.key(Keycode::Tab, &mut s, &[]);
    m.key(Keycode::Tab, &mut s, &[]);
    assert_eq!(m.focus, Focus::Projects);
    assert_eq!(m.selected_file().unwrap().name, "B.PRG");
    assert_eq!(m.key(Keycode::F5, &mut s, &[]), main);
    // Over an unsaved title it asks first, then runs.
    s.set_project("").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[]);
    m.key(Keycode::Space, &mut s, &[]);
    m.key(Keycode::Tab, &mut s, &[]);
    assert!(m.in_field());
    m.text("X");
    m.key(Keycode::F5, &mut s, &[]);
    assert!(matches!(m.mode, Mode::Ask(_, Pending::Discard(_))));
    m.pad(Pad::DPadLeft, &mut s, &[]);
    assert_eq!(m.pad(Pad::East, &mut s, &[]), main);
}

#[test]
fn f5_on_the_files_runs_the_selected_program() {
    let tmp = TempDir::new("f5file");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    s.set_project("GAME").unwrap();
    s.write(FileKind::Txt, MAIN, b"?2", None).unwrap();
    s.write(FileKind::Txt, "B.PRG", b"?3", None).unwrap();
    s.set_project("").unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Down, &mut s, &[]);
    m.key(Keycode::Tab, &mut s, &[]);
    assert_eq!(m.focus, Focus::Files);
    assert_eq!(m.selected_file().unwrap().name, "B.PRG");
    assert_eq!(
        m.key(Keycode::F5, &mut s, &[]),
        Outcome::Open {
            switched: Some("GAME".to_string()),
            open: Open {
                file: "B.PRG".to_string(),
                slot: 0,
                run: true,
                home: false,
            },
        }
    );
}

#[test]
fn f5_on_a_file_that_is_not_a_program_does_nothing() {
    let tmp = TempDir::new("f5dat");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Dat, "D", b"", None).unwrap();
    s.write(FileKind::Txt, MAIN, b"?1", None).unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    m.key(Keycode::Tab, &mut s, &[]);
    m.key(Keycode::End, &mut s, &[]);
    assert_eq!(m.focus, Focus::Files);
    assert_eq!(m.selected_file().unwrap().kind, FileKind::Dat);
    // Neither MAIN.PRG nor the viewer that A would open.
    assert_eq!(m.key(Keycode::F5, &mut s, &[]), Outcome::Stay);
    assert!(matches!(m.mode, Mode::Browse));
}

#[test]
fn drawing_is_the_same_until_something_changes() {
    let tmp = TempDir::new("dry");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Grp, "G", &grp(64, 64), None).unwrap();
    let mut m = ProjectManager::new(&s, (1280, 720));
    let font = Font::blank();
    let key = |m: &ProjectManager| {
        let mut fb = Framebuffer::new(1280, 720);
        crate::ui::dry_run(|| m.draw(&mut fb, &font, false)).key
    };
    let before = key(&m);
    assert_eq!(key(&m), before);
    m.click(m.file_row(0).center(), &mut s, &[]);
    let file = key(&m);
    assert_ne!(file, before);
    m.key(Keycode::Space, &mut s, &[]);
    assert_ne!(key(&m), file);
}

/// A display smaller than the window, down to a handheld's, takes the
/// window in every mode without a panic.
#[test]
fn small_displays() {
    const SIZES: [(u32, u32); 11] = [
        (1000, 600),
        (960, 540),
        (700, 900),
        (640, 480),
        (640, 360),
        (480, 272),
        (427, 320),
        (360, 640),
        (320, 240),
        (160, 120),
        (1, 1),
    ];
    let tmp = TempDir::new("small");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    std::fs::write(s.project_dir("GAME").unwrap().join(MAIN), "PRINT 1\n").unwrap();
    let font = Font::blank();
    for size in SIZES {
        let poke = |m: &mut ProjectManager| {
            let mut fb = Framebuffer::new(size.0, size.1);
            m.draw(&mut fb, &font, false);
            for y in (0..size.1 as i32).step_by(37) {
                for x in (0..size.0 as i32).step_by(41) {
                    m.mouse_move((x, y));
                }
            }
            m.wheel(1);
            m.wheel(-1);
        };
        let keys = [
            Keycode::Down,
            Keycode::Tab,
            Keycode::Down,
            Keycode::Up,
            Keycode::F2,
            Keycode::Escape,
            Keycode::Menu,
            Keycode::Escape,
        ];
        let mut m = ProjectManager::new(&s, size);
        poke(&mut m);
        for key in keys {
            m.key(key, &mut s, &[]);
            poke(&mut m);
        }
        for button in [Button::ProjectMore, Button::FileMore, Button::Toggle] {
            let mut m = ProjectManager::new(&s, size);
            m.key(Keycode::Down, &mut s, &[]);
            m.click(m.button(button).center(), &mut s, &[]);
            poke(&mut m);
            m.right_click((size.0 as i32 / 2, size.1 as i32 / 2), &s);
            poke(&mut m);
        }
    }
}
