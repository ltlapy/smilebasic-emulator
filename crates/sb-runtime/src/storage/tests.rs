use super::names::*;
use super::*;

/// A fresh folder under the system temp directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("sb-storage-{tag}-{}", std::process::id()));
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
fn names() {
    assert_eq!(
        parse_file_name("game.prg", FileKind::Txt).unwrap(),
        (FileKind::Txt, "GAME.PRG".to_string())
    );
    assert_eq!(
        parse_file_name("grp:Pic", FileKind::Txt).unwrap(),
        (FileKind::Grp, "PIC".to_string())
    );
    assert!(parse_file_name("A/B", FileKind::Txt).is_err());
    assert!(parse_file_name("", FileKind::Txt).is_err());
    assert!(parse_file_name("XYZ:A", FileKind::Txt).is_err());
    assert!(parse_file_name(".A", FileKind::Txt).is_err());
    assert_eq!(check_project_name("#sys").unwrap(), "#SYS");
    assert!(check_project_name("#").is_err());
    assert!(check_project_name("A#").is_err());
    assert!(check_project_name("A.B").is_ok());
    assert!(check_project_name(&"A".repeat(32)).is_ok());
    assert!(check_project_name(&format!("#{}", "A".repeat(31))).is_ok());
    assert!(check_project_name(&format!("#{}", "A".repeat(32))).is_err());
    assert_eq!(
        suggest_project_name(&format!("#{}", "a".repeat(40))).len(),
        32
    );
    assert_eq!(suggest_project_name("my game"), "MY_GAME");
    assert_eq!(suggest_project_name("#.ゲーム"), "#___");
    assert_eq!(suggest_project_name(".."), "PROJECT");
    let file = parse_read_name("dat:game/@backup.dat", FileKind::Txt).unwrap();
    assert_eq!(
        (file.kind, file.project.as_deref(), file.name.as_str()),
        (FileKind::Dat, Some("GAME"), "@BACKUP.DAT")
    );
    assert_eq!(file.label(), "DAT:GAME/@BACKUP.DAT");
    let file = parse_read_name("/MAIN.PRG", FileKind::Txt).unwrap();
    assert_eq!(file.project.as_deref(), Some(""), "the workspace");
    assert!(parse_read_name("A/B/C", FileKind::Txt).is_err());
    assert_eq!(parse_read_name("@", FileKind::Txt).unwrap().name, "@");
    assert_eq!(parse_read_name("a@", FileKind::Txt).unwrap().name, "A@");
    assert!(parse_file_name("@X", FileKind::Txt).is_ok());
    assert!(check_project_name("@WORKSPACE").is_err());
    assert!(check_project_name("A@").is_err());
    assert!(parse_read_name("A@/X", FileKind::Txt).is_err());
    assert_eq!(parse_listing("").unwrap(), (None, None));
    assert_eq!(parse_listing("TXT:").unwrap(), (Some(FileKind::Txt), None));
    assert_eq!(
        parse_listing("mygame").unwrap(),
        (None, Some("MYGAME".to_string()))
    );
}

#[test]
fn file_names_may_start_with_a_hash() {
    for fine in [
        "#UPDATE-META",
        "#update-meta",
        "#CON",
        "A-B",
        "@X",
        "_",
        "#@X",
        "#.X",
    ] {
        assert_eq!(
            check_name(fine).unwrap(),
            fine.to_ascii_uppercase(),
            "{fine}"
        );
    }
    for bad in ["A#B", "B#", "##", "#", ".X", "CON", "#A#"] {
        assert!(check_name(bad).is_err(), "{bad}");
    }
    assert!(check_name(&format!("#{}", "A".repeat(31))).is_ok());
    assert!(check_name(&format!("#{}", "A".repeat(32))).is_err());
    let file = parse_read_name("TXT:#UPDATE-META", FileKind::Txt).unwrap();
    assert_eq!((file.project, file.name.as_str()), (None, "#UPDATE-META"));
    // With a `/`, the `#` part is the project, and the name has none.
    let file = parse_read_name("#EXAMPLE/FILE", FileKind::Txt).unwrap();
    assert_eq!(file.project.as_deref(), Some("#EXAMPLE"));
    assert!(parse_read_name("GAME/#X", FileKind::Txt).is_err());
    assert!(parse_read_name("/#X", FileKind::Txt).is_err());
    assert!(parse_file_name("DAT:#X", FileKind::Txt).is_ok());
}

#[test]
fn names_split_as_sb4_splits_them() {
    let split = |spec| split_name(spec).map(|p| (p.kind, p.project, p.name));
    let txt = Some(NamedKind::File(FileKind::Txt));
    assert_eq!(split("TXT:A@B"), Some((txt, None, "A@B")));
    assert_eq!(split("txt:P/F"), Some((txt, Some("P"), "F")));
    assert_eq!(split("png:X"), Some((Some(NamedKind::Png), None, "X")));
    assert_eq!(split("/X"), Some((None, Some(""), "X")));
    assert_eq!(split("/"), Some((None, Some(""), "")));
    assert_eq!(split("P/"), Some((None, Some("P"), "")));
    assert_eq!(split("TXT:"), Some((txt, None, "")));
    assert_eq!(split(""), Some((None, None, "")));
    assert_eq!(split("TXT:A.B:"), None, "a second colon");
    for fine in [
        "@", "A@", "#@", "A@B", "@.X", "#.X", "A.", "_-@", "#A/B", "/#X", "/#", "A/@B",
    ] {
        assert!(split_name(fine).is_some(), "{fine}");
    }
    for bad in [
        "TXT:A:B", "AB:C", "TXTX:A", "XYZ:A", ":A", "A:", ".X", "A B", "A/B/C", "/A/B", "/A/",
        "//", "A//", "A/#B", "#", "#/A", "A/.B", "/.A", "CON", "A/con", "é", "Aé", "A*", "A\\B",
        "A/B*",
    ] {
        assert!(split_name(bad).is_none(), "{bad}");
    }
    // Valid to the parser, `/#X` is still not taken as a file name.
    assert!(parse_read_name("/#X", FileKind::Txt).is_err());
    assert_eq!(check_name("@.x").unwrap(), "@.X");
    assert_eq!(check_name("A@B").unwrap(), "A@B");
    assert!(check_name("A#").is_err());
    let file = parse_read_name("TXT:A@B", FileKind::Dat).unwrap();
    assert_eq!((file.kind, file.name.as_str()), (FileKind::Txt, "A@B"));
    assert!(parse_read_name("TXT:A:B", FileKind::Txt).is_err());
    assert!(parse_file_name("PNG:A", FileKind::Txt).is_err());
    assert!(parse_file_name("/A", FileKind::Txt).is_err());
    assert!(parse_listing("TXT:P/F").is_err());
    assert_eq!(parse_listing("/").unwrap(), (None, Some(String::new())));
    assert_eq!(
        parse_listing("DAT:p/").unwrap(),
        (Some(FileKind::Dat), Some("P".to_string()))
    );
}

#[test]
fn name_errors_as_sb4_raises_them() {
    use NameError::{Illegal, TooLong};
    for (spec, error) in [
        ("TXT:A", None),
        ("TXT:A@B", None),
        ("TXT:@.X", None),
        ("A/B", None),
        ("/A", None),
        ("TXT:A:B", Some(Illegal)),
        ("AB:C", Some(Illegal)),
        ("", Some(Illegal)),
        ("TXT:", Some(Illegal)),
        ("P/", Some(Illegal)),
        ("/", Some(Illegal)),
        ("A/B/C", Some(Illegal)),
        ("A*", Some(Illegal)),
        ("TXT:CON", Some(Illegal)),
    ] {
        assert_eq!(file_name_error(spec), error, "{spec}");
    }
    let (max, long) = ("A".repeat(MAX_NAME), "A".repeat(MAX_NAME + 1));
    assert_eq!(file_name_error(&format!("TXT:{max}")), None);
    assert_eq!(file_name_error(&format!("TXT:{long}")), Some(TooLong));
    assert_eq!(file_name_error(&format!("{max}/{max}")), None);
    assert_eq!(file_name_error(&format!("{long}/A")), Some(TooLong));
    assert_eq!(file_name_error(&format!("{long}*")), Some(Illegal));
    for fine in ["TXT:", "TXT:P", "P/", "/", "TXT:/", "#SYS"] {
        assert_eq!(listing_name_error(fine), None, "{fine}");
    }
    for bad in ["", "P/F", "/F", "TXT:A:B", "A*"] {
        assert_eq!(listing_name_error(bad), Some(Illegal), "{bad}");
    }
    assert_eq!(listing_name_error(&long), Some(TooLong));
    assert_eq!(listing_name_error(&format!("DAT:{long}/")), Some(TooLong));
}

#[test]
fn names_sb4_refuses_and_names_windows_cannot_hold() {
    let refused = [
        "CON", "con", "PRN", "AUX", "NUL", "COM1", "COM4", "LPT1", "LPT4",
    ];
    for name in refused {
        assert!(is_reserved_name(name), "{name}");
        assert!(check_project_name(name).is_err(), "{name}");
        assert!(check_name(name).is_err(), "{name}");
    }
    for spec in [
        "TXT:CON",
        "NUL/A",
        "TXT:A/LPT2",
        "DAT:COM3",
        "CON/",
        "TXT:AUX",
    ] {
        assert!(split_name(spec).is_none(), "{spec}");
    }
    // Windows takes these for devices too, so their folders get a mark
    // there; SmileBASIC 4 takes them.
    for name in ["COM5", "COM9", "COM0", "LPT5", "LPT9", "NUL.TXT", "CON.A.B"] {
        assert!(!is_reserved_name(name), "{name}");
        assert!(is_windows_device(name), "{name}");
        assert!(check_project_name(name).is_ok(), "{name}");
        assert!(check_name(name).is_ok(), "{name}");
        let folder = folder_name(name);
        assert_eq!(folder.starts_with(ESCAPE), cfg!(windows), "{name}");
        assert_eq!(folder_project(&folder), name);
    }
    for fine in [
        "CONSOLE", "COM", "COM10", "#CON", "@CON", "ACON", "LPTX", "NULL",
    ] {
        assert!(!is_windows_device(fine), "{fine}");
        assert!(!is_reserved_name(fine), "{fine}");
        assert_eq!(folder_name(fine), fine);
    }
    assert!(check_project_name("#CON").is_ok());
    assert!(check_name("@CON").is_ok());
    assert!(split_name("TXT:CON.A").is_some());
    assert!(split_name("TXT:@CON").is_some());
    assert_eq!(folder_project("@CON"), "@CON");
    assert_eq!(folder_project("@WORKSPACE"), "@WORKSPACE");
    for dotted in ["A.", "A..", "@A."] {
        assert_eq!(check_name(dotted).is_err(), cfg!(windows), "{dotted}");
    }
    assert_eq!(check_project_name("A.").is_err(), cfg!(windows));
    assert_eq!(suggest_project_name("con"), "_CON");
    assert_eq!(suggest_project_name("#CON"), "#CON");
    assert_eq!(suggest_project_name("COM5"), "COM5");
    assert_eq!(windows_folder_name("GAME.".to_string()), "GAME");
    assert_eq!(windows_folder_name("#.".to_string()), "#PROJECT");
    assert_eq!(windows_folder_name("GAME".to_string()), "GAME");
    // Spaces never were legal, trailing or not.
    assert!(check_project_name("A ").is_err());
}

#[test]
fn files_and_projects() {
    let tmp = TempDir::new("files");
    let mut s = Storage::new(tmp.0.clone());
    s.write(FileKind::Txt, "A", b"1", Some(BACKUP_NAME))
        .unwrap();
    s.write(FileKind::Txt, "A", b"2", Some(BACKUP_NAME))
        .unwrap();
    s.write(FileKind::Dat, "D", b"x", None).unwrap();
    assert_eq!(s.read(FileKind::Txt, "A").unwrap(), b"2");
    assert_eq!(s.read(FileKind::Txt, BACKUP_NAME).unwrap(), b"1");
    assert_eq!(
        s.list(Some(FileKind::Txt), None).unwrap(),
        [
            (FileKind::Txt, BACKUP_NAME.to_string()),
            (FileKind::Txt, "A".to_string())
        ]
    );
    assert_eq!(s.list(None, None).unwrap().len(), 3);

    s.rename(FileKind::Txt, "A", "B").unwrap();
    assert!(!s.exists(FileKind::Txt, "A") && s.exists(FileKind::Txt, "B"));
    s.delete(FileKind::Txt, "B").unwrap();
    assert!(matches!(
        s.read(FileKind::Txt, "B"),
        Err(StorageError::NotFound(_))
    ));

    assert!(matches!(
        s.set_project("game"),
        Err(StorageError::NotFound(_))
    ));
    s.create_project("game").unwrap();
    s.set_project("game").unwrap();
    assert_eq!(s.project(), "GAME");
    assert!(s.list(None, None).unwrap().is_empty());
    assert_eq!(s.list(None, Some("")).unwrap().len(), 2);
    assert_eq!(s.projects().unwrap(), ["GAME"]);
    assert!(s.set_project("@WORKSPACE").is_err());
    s.create_project("#sys").unwrap();
    s.set_project("#sys").unwrap();
    assert_eq!(s.project(), "#SYS");
}

#[test]
fn folder_times_for_the_lists() {
    let tmp = TempDir::new("times");
    let s = Storage::new(tmp.0.clone());
    assert_eq!(s.changed_at(None), None, "no folder yet");
    s.create_project("GAME").unwrap();
    let time = |dir: &Path| std::fs::metadata(dir).unwrap().modified().ok();
    assert_eq!(s.changed_at(None), time(&tmp.0));
    assert_eq!(s.changed_at(Some("GAME")), time(&tmp.0.join("GAME")));
    assert_eq!(s.changed_at(Some("NONE")), None);
    assert_eq!(Storage::none().changed_at(None), None);
}

#[test]
fn copying_between_projects() {
    let tmp = TempDir::new("copy");
    let s = Storage::new(tmp.0.clone());
    s.create_project("B").unwrap();
    s.write(FileKind::Txt, "A", b"?1", None).unwrap();
    let name = s
        .copy_file(FileKind::Txt, ("", "A"), ("B", "c.prg"))
        .unwrap();
    assert_eq!(name, "C.PRG");
    assert!(s.exists_in("B", FileKind::Txt, "C.PRG"));
    assert!(s.copy_file(FileKind::Txt, ("", "A"), ("B", "a/b")).is_err());
    assert!(
        s.copy_file(FileKind::Txt, ("", "A"), ("NONE", "A"))
            .is_err()
    );
    assert!(s.copy_file(FileKind::Dat, ("", "A"), ("B", "A")).is_err());
    s.delete_in("B", FileKind::Txt, "C.PRG").unwrap();
    assert!(!s.exists_in("B", FileKind::Txt, "C.PRG"));
    assert!(s.delete_in("B", FileKind::Txt, "C.PRG").is_err());
}

#[test]
fn managing_projects() {
    let tmp = TempDir::new("projects");
    let mut s = Storage::new(tmp.0.clone());
    assert_eq!(s.create_project("game").unwrap(), "GAME");
    assert!(matches!(
        s.create_project("GAME"),
        Err(StorageError::Exists(_))
    ));
    assert!(s.create_project("a b").is_err());

    s.set_project("GAME").unwrap();
    s.write(FileKind::Txt, "MAIN", b"1", None).unwrap();
    assert_eq!(s.rename_project("GAME", "#Demo").unwrap(), "#DEMO");
    assert_eq!(s.project(), "#DEMO", "the current project follows");
    assert_eq!(s.read(FileKind::Txt, "MAIN").unwrap(), b"1");

    // A folder copied in by hand keeps its name until renamed.
    std::fs::create_dir_all(tmp.0.join("my game")).unwrap();
    assert!(s.projects().unwrap().contains(&"my game".to_string()));
    assert_eq!(s.rename_project("my game", "MY_GAME").unwrap(), "MY_GAME");
    s.delete_project("#DEMO").unwrap();
    assert_eq!(s.project(), "", "back to the workspace");
    assert_eq!(s.projects().unwrap(), ["MY_GAME"]);
    for bad in ["", "@WORKSPACE", "..", "NONE"] {
        assert!(s.delete_project(bad).is_err(), "{bad:?}");
    }

    assert!(matches!(
        Storage::none().read(FileKind::Txt, "A"),
        Err(StorageError::Unavailable)
    ));
}

#[test]
fn duplicating_and_renaming_in_projects() {
    let tmp = TempDir::new("duplicate");
    let s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    s.write_file_in("GAME", "TMAIN.PRG", b"?1").unwrap();
    s.write_file_in("GAME", "@META.TXT", b"Game\n").unwrap();
    assert_eq!(s.duplicate_project("GAME").unwrap(), "GAME2");
    assert_eq!(s.duplicate_project("GAME").unwrap(), "GAME3");
    assert_eq!(s.read_file_in("GAME3", "TMAIN.PRG").unwrap(), b"?1");
    assert_eq!(s.read_file_in("GAME3", "@META.TXT").unwrap(), b"Game\n");
    s.write(FileKind::Dat, "D", b"", None).unwrap();
    assert_eq!(s.duplicate_project("").unwrap(), "WORKSPACE2");
    assert!(s.exists_in("WORKSPACE2", FileKind::Dat, "D"));
    assert!(s.duplicate_project("NONE").is_err());
    let long = "L".repeat(MAX_NAME);
    s.create_project(&long).unwrap();
    let copy = s.duplicate_project(&long).unwrap();
    assert_eq!(copy.len(), MAX_NAME);
    assert!(copy.ends_with('2'));

    assert_eq!(
        s.rename_in("GAME", FileKind::Txt, "MAIN.PRG", "start.prg")
            .unwrap(),
        "START.PRG"
    );
    assert!(s.exists_in("GAME", FileKind::Txt, "START.PRG"));
    assert!(!s.exists_in("GAME", FileKind::Txt, "MAIN.PRG"));
    s.write_file_in("GAME", "TB", b"").unwrap();
    assert!(matches!(
        s.rename_in("GAME", FileKind::Txt, "START.PRG", "B"),
        Err(StorageError::Exists(_))
    ));
    assert!(s.rename_in("GAME", FileKind::Txt, "B", "a/b").is_err());
    // The metadata is written whole, leaving no temporary file.
    s.write_file_in("GAME", "@META.TXT", b"New\n").unwrap();
    let names: Vec<_> = std::fs::read_dir(tmp.0.join("GAME"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
}

#[test]
fn a_file_over_the_limit_is_refused_without_reading_it() {
    let tmp = TempDir::new("large");
    let mut s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    s.set_project("GAME").unwrap();
    // Sparse, so that the test takes no room, and reading it whole would
    // show as the time and memory the check is there to save.
    let path = tmp.0.join("GAME/THUGE");
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(MAX_FILE + 1).unwrap();
    drop(file);
    let too_large = |e: StorageError| e.to_string().contains("too large");
    assert!(s.read(FileKind::Txt, "HUGE").is_err_and(too_large));
    assert!(s.read_project_file("THUGE").is_err_and(too_large));
    let file = parse_read_name("HUGE", FileKind::Txt).unwrap();
    assert!(s.read_ref(&file).is_err_and(too_large));
    assert!(read_chosen(&path).is_err());
    assert!(s.exists(FileKind::Txt, "HUGE"), "it is still listed");

    let file = std::fs::File::create(&path).unwrap();
    file.set_len(16).unwrap();
    drop(file);
    assert_eq!(s.read(FileKind::Txt, "HUGE").unwrap().len(), 16);
    assert_eq!(read_chosen(&path).unwrap().len(), 16);
}

#[test]
fn a_stale_temporary_file_goes_when_the_next_write_comes() {
    let tmp = TempDir::new("stale");
    let s = Storage::new(tmp.0.clone());
    s.create_project("GAME").unwrap();
    std::fs::write(tmp.0.join("GAME/.@META.TXT.tmp"), "old").unwrap();
    s.write_file_in("GAME", "@META.TXT", b"new").unwrap();
    assert_eq!(s.read_file_in("GAME", "@META.TXT").unwrap(), b"new");
    assert!(!tmp.0.join("GAME/.@META.TXT.tmp").exists());
}

#[test]
fn something_other_than_a_file_is_not_read_or_written_as_one() {
    let tmp = TempDir::new("folder");
    let s = Storage::new(tmp.0.clone());
    std::fs::create_dir_all(tmp.0.join("@WORKSPACE/TA")).unwrap();
    assert!(s.read(FileKind::Txt, "A").is_err());
    assert!(s.write(FileKind::Txt, "A", b"", None).is_err());
    assert!(!s.exists(FileKind::Txt, "A"));
}

/// A user's folder holding `files` (name, contents), opened as the
/// current project beside an empty storage folder.
fn user_folder(tmp: &TempDir, folder: &str, files: &[(&str, &[u8])]) -> (Storage, PathBuf) {
    let dir = tmp.0.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    let mut s = Storage::new(tmp.0.join("projects"));
    s.open_folder(&dir).unwrap();
    (s, dir)
}

fn on_disk(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = (std::fs::read_dir(dir).unwrap())
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn txt(name: &str) -> (FileKind, String) {
    (FileKind::Txt, name.to_string())
}

#[test]
fn folder_names_for_projects() {
    assert_eq!(folder_project_name("hgtest"), "HGTEST");
    assert_eq!(folder_project_name("hangul lib"), "HANGUL_LIB");
    assert_eq!(folder_project_name("#sys"), "_SYS");
    assert_eq!(folder_project_name("@WORKSPACE"), "_WORKSPACE");
    assert_eq!(folder_project_name("ハングル"), "____");
    assert_eq!(folder_project_name(""), "PROJECT");
}

#[test]
fn a_plain_folder_maps_both_forms_and_leaves_out_the_rest() {
    let tmp = TempDir::new("folder-plain");
    let (s, _) = user_folder(
        &tmp,
        "hgtest",
        &[
            ("HGLIB.PRG.txt", b"lib"),
            ("hgtest.prg.txt", b"test"),
            ("TEST.PRG", b"plain"),
            ("BSCORES", b"PCBN0004 and the rest"),
            ("GPIC", b"\x89PNG..."),
            ("GAME.PRG", b"not a GRP"),
            ("bad name.txt", b""),
            ("@META.TXT", b"Title\n"),
            (".hidden", b""),
        ],
    );
    assert_eq!(s.project(), "HGTEST");
    assert_eq!(
        s.list(None, None).unwrap(),
        [
            txt("GAME.PRG"),
            txt("HGLIB.PRG"),
            txt("HGTEST.PRG"),
            txt("TEST.PRG"),
            (FileKind::Dat, "SCORES".to_string()),
            (FileKind::Grp, "PIC".to_string()),
        ]
    );
    assert_eq!(s.read(FileKind::Txt, "HGTEST.PRG").unwrap(), b"test");
    assert_eq!(s.read(FileKind::Txt, "TEST.PRG").unwrap(), b"plain");
    assert!(!s.exists(FileKind::Txt, "EST.PRG"), "a plain name it is");
    assert!(s.exists(FileKind::Dat, "SCORES"));
    assert!(!s.exists(FileKind::Txt, "BSCORES"));
    // Named with the project, the same as the files of another project.
    let file = parse_read_name("HGTEST/HGLIB.PRG", FileKind::Txt).unwrap();
    assert_eq!(s.read_ref(&file).unwrap(), b"lib");
    assert_eq!(s.folder_file("hgtest.prg.txt"), Some(txt("HGTEST.PRG")));
    assert_eq!(s.folder_file("@META.TXT"), None);
    assert_eq!(s.read_project_file("@META.TXT").unwrap(), b"Title\n");
}

#[test]
fn of_two_files_for_one_name_the_sb4_form_wins_then_txt() {
    let tmp = TempDir::new("folder-conflict");
    let (s, _) = user_folder(
        &tmp,
        "GAME",
        &[
            ("META", b""),
            ("THGLIB.PRG", b"sb4"),
            ("HGLIB.PRG.txt", b"txt"),
            ("MAIN.PRG.txt", b"txt"),
            ("MAIN.PRG", b"bare"),
        ],
    );
    assert_eq!(s.read(FileKind::Txt, "HGLIB.PRG").unwrap(), b"sb4");
    assert_eq!(s.read(FileKind::Txt, "MAIN.PRG").unwrap(), b"txt");
    assert_eq!(
        s.list(None, None).unwrap(),
        [txt("HGLIB.PRG"), txt("MAIN.PRG")]
    );
}

#[test]
fn a_folder_with_sb4_names_reads_them_so() {
    let tmp = TempDir::new("folder-sb4");
    let (s, dir) = user_folder(
        &tmp,
        "GAME",
        &[
            ("TMAIN.PRG", b"main"),
            ("T@BACKUP.PRG", b"old"),
            ("BDATA", b"no header"),
        ],
    );
    assert_eq!(
        s.list(None, None).unwrap(),
        [
            txt("@BACKUP.PRG"),
            txt("MAIN.PRG"),
            (FileKind::Dat, "DATA".to_string())
        ]
    );
    s.write(FileKind::Txt, "NEW", b"1", None).unwrap();
    s.write(FileKind::Dat, "D", b"1", None).unwrap();
    assert!(dir.join("TNEW").is_file() && dir.join("BD").is_file());
}

#[test]
fn new_files_follow_the_folders_names_and_old_ones_keep_theirs() {
    let tmp = TempDir::new("folder-new");
    let (s, dir) = user_folder(
        &tmp,
        "LIB",
        &[
            ("hglib.prg.txt", b"1"),
            ("HGTEST.PRG.txt", b""),
            ("MAIN.PRG", b""),
        ],
    );
    s.write(FileKind::Txt, "HGLIB.PRG", b"2", Some(BACKUP_NAME))
        .unwrap();
    s.write(FileKind::Txt, "NEW.PRG", b"", Some(BACKUP_NAME))
        .unwrap();
    s.write(FileKind::Txt, "README.TXT", b"", None).unwrap();
    s.write(FileKind::Txt, "META", b"", None).unwrap();
    s.write(FileKind::Dat, "SCORES", b"PCBN0004", None).unwrap();
    assert_eq!(
        on_disk(&dir),
        [
            "@BACKUP.PRG.txt",
            "BSCORES",
            "HGTEST.PRG.txt",
            "MAIN.PRG",
            "META.txt",
            "NEW.PRG.txt",
            "README.TXT.txt",
            "hglib.prg.txt",
        ]
    );
    assert_eq!(s.read(FileKind::Txt, "HGLIB.PRG").unwrap(), b"2");
    assert_eq!(s.read(FileKind::Txt, BACKUP_NAME).unwrap(), b"1");
    assert_eq!(s.read(FileKind::Txt, "README.TXT").unwrap(), b"");
    assert!(s.exists(FileKind::Dat, "SCORES"));

    s.rename(FileKind::Txt, "MAIN.PRG", "START.PRG").unwrap();
    assert!(dir.join("START.PRG.txt").is_file() && !dir.join("MAIN.PRG").exists());
    s.delete(FileKind::Txt, "HGTEST.PRG").unwrap();
    assert!(!dir.join("HGTEST.PRG.txt").exists());

    // When most of them have no `.txt`, new ones get none either.
    let tmp = TempDir::new("folder-bare");
    let plain: [(&str, &[u8]); 3] = [("MAIN.PRG", b""), ("OTHER.PRG", b""), ("A.txt", b"")];
    let (s, dir) = user_folder(&tmp, "BARE", &plain);
    s.write(FileKind::Txt, "NEW.PRG", b"", None).unwrap();
    s.write(FileKind::Txt, "README.TXT", b"", None).unwrap();
    assert_eq!(
        on_disk(&dir),
        [
            "A.txt",
            "MAIN.PRG",
            "NEW.PRG",
            "OTHER.PRG",
            "README.TXT.txt"
        ]
    );
}

#[test]
fn files_there_from_the_start_are_originals_until_changed() {
    let tmp = TempDir::new("folder-originals");
    let (s, _) = user_folder(&tmp, "LIB", &[("HGLIB.PRG.txt", b"1"), ("MAIN.PRG", b"")]);
    let file = |name: &str| parse_read_name(name, FileKind::Txt).unwrap();
    assert_eq!(
        s.original(&file("HGLIB.PRG")).as_deref(),
        Some("HGLIB.PRG.txt")
    );
    assert_eq!(s.original(&file("NEW.PRG")), None);
    s.write(FileKind::Txt, "HGLIB.PRG", b"2", None).unwrap();
    assert_eq!(s.original(&file("HGLIB.PRG")), None, "asked once");
    // A copy for a subprogram sees the same.
    let copy = s.clone();
    copy.delete(FileKind::Txt, "MAIN.PRG").unwrap();
    s.write(FileKind::Txt, "MAIN.PRG", b"new", None).unwrap();
    assert_eq!(s.original(&file("MAIN.PRG")), None);
    // Files elsewhere are not originals.
    let mut s = s;
    s.set_project("").unwrap();
    s.write(FileKind::Txt, "HGLIB.PRG", b"", None).unwrap();
    assert_eq!(s.original(&file("HGLIB.PRG")), None);
    assert_eq!(s.original(&file("LIB/MAIN.PRG")), None);
}

#[test]
fn the_folder_stands_among_the_projects_but_stays_the_users() {
    let tmp = TempDir::new("folder-projects");
    let (mut s, dir) = user_folder(&tmp, "lib", &[("MAIN.PRG", b"?1")]);
    s.create_project("OTHER").unwrap();
    std::fs::create_dir_all(tmp.0.join("projects/LIB")).unwrap();
    assert_eq!(s.projects().unwrap(), ["LIB", "OTHER"]);
    assert!(s.create_project("LIB").is_err());
    s.set_project("OTHER").unwrap();
    s.write(FileKind::Txt, "A", b"", None).unwrap();
    assert!(tmp.0.join("projects/OTHER/TA").is_file());
    s.set_project("LIB").unwrap();
    assert_eq!(s.read(FileKind::Txt, "MAIN.PRG").unwrap(), b"?1");
    for refused in [
        s.delete_project("LIB").err(),
        s.rename_project("LIB", "X").err(),
        s.duplicate_project("LIB").err(),
    ] {
        assert!(refused.is_some());
    }
    assert!(dir.join("MAIN.PRG").is_file());
    assert_eq!(s.project(), "LIB");
    assert_eq!(
        s.copy_file(FileKind::Txt, ("LIB", "MAIN.PRG"), ("OTHER", "M"))
            .unwrap(),
        "M"
    );
    assert_eq!(s.read_in("OTHER", FileKind::Txt, "M").unwrap(), b"?1");
    assert!(s.file_info("LIB", FileKind::Txt, "MAIN.PRG").is_some());
}

/// Planted links, each leading to a file outside the storage folder.
#[cfg(unix)]
mod links {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A storage folder inside a temporary folder that also holds the
    /// file `outside`, which must never change or be read.
    fn arena(tag: &str) -> (TempDir, Storage, PathBuf) {
        let tmp = TempDir::new(tag);
        let root = tmp.0.join("root");
        std::fs::create_dir_all(root.join("@WORKSPACE")).unwrap();
        std::fs::create_dir_all(root.join("GAME")).unwrap();
        let outside = tmp.0.join("outside");
        std::fs::write(&outside, "outside").unwrap();
        (tmp, Storage::new(root), outside)
    }

    fn is_link(path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    }

    #[test]
    fn a_link_at_a_temporary_files_name_takes_no_write() {
        let (tmp, s, outside) = arena("link-temp");
        symlink(&outside, tmp.0.join("root/GAME/.@META.TXT.tmp")).unwrap();
        assert!(s.write_file_in("GAME", "@META.TXT", b"new").is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
        assert!(s.read_file_in("GAME", "@META.TXT").is_err());
    }

    #[test]
    fn a_link_at_a_metadata_files_name_stays_as_it_is() {
        let (tmp, s, outside) = arena("link-meta");
        let link = tmp.0.join("root/GAME/@META.TXT");
        symlink(&outside, &link).unwrap();
        assert!(s.write_file_in("GAME", "@META.TXT", b"new").is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
        assert!(is_link(&link));
    }

    #[test]
    fn saving_over_the_backup_refuses_a_link_there() {
        let (tmp, s, outside) = arena("link-backup");
        symlink(&outside, tmp.0.join("root/@WORKSPACE/T@BACKUP.PRG")).unwrap();
        let saved = s.write(FileKind::Txt, BACKUP_NAME, b"new", Some(BACKUP_NAME));
        assert!(saved.is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
    }

    #[test]
    fn a_backup_made_over_a_link_replaces_the_link() {
        let (tmp, s, outside) = arena("link-backup2");
        let link = tmp.0.join("root/@WORKSPACE/T@BACKUP.PRG");
        symlink(&outside, &link).unwrap();
        s.write(FileKind::Txt, "A", b"1", Some(BACKUP_NAME))
            .unwrap();
        s.write(FileKind::Txt, "A", b"2", Some(BACKUP_NAME))
            .unwrap();
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
        assert!(!is_link(&link));
        assert_eq!(s.read(FileKind::Txt, BACKUP_NAME).unwrap(), b"1");
    }

    #[test]
    fn a_dangling_link_makes_no_file_where_it_points() {
        let (tmp, s, _) = arena("link-dangling");
        let target = tmp.0.join("created");
        symlink(&target, tmp.0.join("root/@WORKSPACE/TX")).unwrap();
        let saved = s.write(FileKind::Txt, "X", b"new", Some(BACKUP_NAME));
        assert!(saved.is_err());
        assert!(s.write(FileKind::Txt, "X", b"new", None).is_err());
        assert!(!target.exists());
    }

    #[test]
    fn copying_does_not_write_through_a_link_or_read_from_one() {
        let (tmp, s, outside) = arena("link-copy");
        s.write(FileKind::Txt, "A", b"mine", None).unwrap();
        symlink(&outside, tmp.0.join("root/GAME/TB")).unwrap();
        let copied = s.copy_file(FileKind::Txt, ("", "A"), ("GAME", "B"));
        assert!(copied.is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
        let copied = s.copy_file(FileKind::Txt, ("GAME", "B"), ("", "C"));
        assert!(matches!(copied, Err(StorageError::NotFound(_))));
        assert!(!s.exists(FileKind::Txt, "C"));
    }

    #[test]
    fn a_linked_file_reads_as_nothing() {
        let (tmp, mut s, outside) = arena("link-read");
        symlink(&outside, tmp.0.join("root/@WORKSPACE/TLEAK")).unwrap();
        symlink(&outside, tmp.0.join("root/GAME/TLEAK")).unwrap();
        assert!(!s.exists(FileKind::Txt, "LEAK"));
        assert!(s.read(FileKind::Txt, "LEAK").is_err());
        assert!(s.read_file_in("GAME", "TLEAK").is_err());
        assert!(s.file_info("GAME", FileKind::Txt, "LEAK").is_none());
        assert!(!s.exists_in("GAME", FileKind::Txt, "LEAK"));
        assert!(s.list(None, None).unwrap().is_empty());
        let file = parse_read_name("GAME/LEAK", FileKind::Txt).unwrap();
        assert!(!s.exists_ref(&file));
        assert!(s.read_ref(&file).is_err());
        s.set_project("GAME").unwrap();
        assert!(s.read(FileKind::Txt, "LEAK").is_err());
    }

    #[test]
    fn a_linked_project_is_no_project() {
        let (tmp, mut s, _) = arena("link-project");
        let away = tmp.0.join("away");
        std::fs::create_dir_all(&away).unwrap();
        std::fs::write(away.join("TA"), "away").unwrap();
        symlink(&away, tmp.0.join("root/LINK")).unwrap();
        assert_eq!(s.projects().unwrap(), ["GAME"]);
        assert!(!s.project_exists("LINK"));
        assert!(matches!(
            s.set_project("LINK"),
            Err(StorageError::NotFound(_))
        ));
        let file = parse_read_name("LINK/A", FileKind::Txt).unwrap();
        assert!(s.read_ref(&file).is_err());
        assert!(s.read_file_in("LINK", "TA").is_err());
        assert!(s.write_file_in("LINK", "TB", b"").is_err());
        assert!(s.list(None, Some("LINK")).is_err());
        assert!(s.create_project("LINK").is_err());
        assert!(s.duplicate_project("LINK").is_err());
        assert!(s.delete_project("LINK").is_err());
        assert_eq!(std::fs::read_dir(&away).unwrap().count(), 1);
    }

    #[test]
    fn a_project_that_turns_into_a_link_takes_no_more_files() {
        let (tmp, mut s, _) = arena("link-current");
        s.set_project("GAME").unwrap();
        let away = tmp.0.join("away");
        std::fs::create_dir_all(&away).unwrap();
        std::fs::remove_dir(tmp.0.join("root/GAME")).unwrap();
        symlink(&away, tmp.0.join("root/GAME")).unwrap();
        assert!(s.write(FileKind::Txt, "A", b"", None).is_err());
        assert_eq!(std::fs::read_dir(&away).unwrap().count(), 0);
    }

    #[test]
    fn a_linked_workspace_is_refused_but_can_be_returned_to() {
        let (tmp, mut s, _) = arena("link-workspace");
        let away = tmp.0.join("away");
        std::fs::create_dir_all(&away).unwrap();
        std::fs::remove_dir(tmp.0.join("root/@WORKSPACE")).unwrap();
        symlink(&away, tmp.0.join("root/@WORKSPACE")).unwrap();
        s.set_project("").unwrap();
        assert!(s.write(FileKind::Txt, "A", b"", None).is_err());
        assert!(s.list(None, None).is_err());
        assert_eq!(std::fs::read_dir(&away).unwrap().count(), 0);
    }

    #[test]
    fn duplicating_leaves_links_behind() {
        let (tmp, s, outside) = arena("link-duplicate");
        s.write_file_in("GAME", "TMAIN.PRG", b"?1").unwrap();
        symlink(&outside, tmp.0.join("root/GAME/TLEAK")).unwrap();
        assert_eq!(s.duplicate_project("GAME").unwrap(), "GAME2");
        assert!(s.exists_in("GAME2", FileKind::Txt, "MAIN.PRG"));
        let leak = tmp.0.join("root/GAME2/TLEAK");
        assert!(std::fs::symlink_metadata(leak).is_err());
    }

    #[test]
    fn the_users_folder_takes_no_links_either() {
        let (tmp, _, outside) = arena("link-folder");
        let dir = tmp.0.join("mine");
        std::fs::create_dir_all(&dir).unwrap();
        symlink(&outside, dir.join("LEAK.PRG.txt")).unwrap();
        symlink(&outside, dir.join("TLEAK")).unwrap();
        let mut s = Storage::new(tmp.0.join("root"));
        s.open_folder(&dir).unwrap();
        assert!(s.list(None, None).unwrap().is_empty());
        assert!(s.read(FileKind::Txt, "LEAK.PRG").is_err());
        assert!(s.write(FileKind::Txt, "LEAK.PRG", b"new", None).is_err());
        assert!(s.write(FileKind::Txt, "LEAK", b"new", None).is_ok());
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
        assert!(is_link(&dir.join("TLEAK")));
        // The folder itself may be a link, the same as the storage folder.
        let linked = tmp.0.join("linked");
        symlink(&dir, &linked).unwrap();
        let mut s = Storage::new(tmp.0.join("root"));
        assert_eq!(s.open_folder(&linked).unwrap(), "MINE");
        assert_eq!(s.read(FileKind::Txt, "LEAK").unwrap(), b"new");
    }

    #[test]
    fn the_storage_folder_itself_may_be_a_link() {
        let (tmp, _, _) = arena("link-root");
        let moved = tmp.0.join("moved");
        symlink(tmp.0.join("root"), &moved).unwrap();
        let mut s = Storage::new(moved);
        s.write(FileKind::Txt, "A", b"1", Some(BACKUP_NAME))
            .unwrap();
        assert_eq!(s.read(FileKind::Txt, "A").unwrap(), b"1");
        s.set_project("GAME").unwrap();
        s.write_project_file("@META.TXT", b"t").unwrap();
        assert_eq!(s.read_project_file("@META.TXT").unwrap(), b"t");
        assert_eq!(s.projects().unwrap(), ["GAME"]);
    }
}
