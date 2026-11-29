//! Files and projects, laid out as SmileBASIC 4 keeps them: one folder per
//! project, each file named by a one-letter type prefix and its name
//! (`TGAME.PRG` is the TXT file `GAME.PRG`).
//!
//! The workspace project (`PROJECT ""`) lives in the `@WORKSPACE` folder;
//! `@` cannot appear in project names, so it never clashes with one.
//!
//! Projects get copied in from elsewhere, so nothing here follows a symbolic
//! link found among the projects or in one: such a link could lead a read or
//! a write out of the storage folder. The storage folder itself may be one.
//!
//! One more project can come from the user's own folder, outside the
//! storage folder: the one that holds a program run from the command line
//! (see [`Storage::open_folder`]). Its files may have plain names too
//! (`HGLIB.PRG.txt`), and it takes no links either.

pub mod confirm;
mod folder;
pub mod meta;
pub mod resources;
pub mod sbfile;
pub mod transfer;

use folder::Folder;
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

const WORKSPACE_DIR: &str = "@WORKSPACE";
/// SmileBASIC 4's limit on file and project name length.
pub const MAX_NAME: usize = 32;
/// The previous version of a program overwritten by SAVE.
pub const BACKUP_NAME: &str = "@BACKUP.PRG";
/// The largest file read or saved, looked at before any of it is read, so
/// that a huge file in a project cannot take all the memory. SmileBASIC 4
/// has about 128 MiB for a program, so an array filling that, in strings
/// that grow as UTF-8 too, still fits.
pub const MAX_FILE: u64 = crate::storage::sbfile::MAX_BODY as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileKind {
    Txt,
    Dat,
    Grp,
    Jpg,
}

const KINDS: [FileKind; 4] = [FileKind::Txt, FileKind::Dat, FileKind::Grp, FileKind::Jpg];

impl FileKind {
    pub fn name(self) -> &'static str {
        match self {
            FileKind::Txt => "TXT",
            FileKind::Dat => "DAT",
            FileKind::Grp => "GRP",
            FileKind::Jpg => "JPG",
        }
    }

    /// The previous version of a file overwritten by SAVEV or SAVEG.
    pub fn backup_name(self) -> &'static str {
        match self {
            FileKind::Txt => "@BACKUP.TXT",
            FileKind::Dat => "@BACKUP.DAT",
            FileKind::Grp => "@BACKUP.GRP",
            FileKind::Jpg => "@BACKUP.JPG",
        }
    }

    /// The letter that starts the names of this type's files.
    pub fn prefix(self) -> char {
        match self {
            FileKind::Txt => 'T',
            FileKind::Dat => 'B',
            FileKind::Grp => 'G',
            // SmileBASIC 4's prefix for JPG files.
            FileKind::Jpg => 'J',
        }
    }

    pub fn from_prefix(prefix: char) -> Option<FileKind> {
        KINDS.into_iter().find(|k| k.prefix() == prefix)
    }

    pub(crate) fn from_name(name: &str) -> Option<FileKind> {
        KINDS
            .into_iter()
            .find(|k| k.name().eq_ignore_ascii_case(name))
    }
}

#[derive(Debug)]
pub enum StorageError {
    /// No storage folder was configured.
    Unavailable,
    BadName(String),
    BadKind(String),
    NotFound(String),
    Exists(String),
    /// A write in one of SmileBASIC 4's own `#` projects, which take no
    /// files.
    SystemProject,
    Io(io::Error),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::Unavailable => write!(f, "no storage folder"),
            StorageError::BadName(n) => write!(f, "illegal name {n:?}"),
            StorageError::BadKind(k) => write!(f, "unknown file type {k:?}"),
            StorageError::NotFound(n) => write!(f, "{n} not found"),
            StorageError::Exists(n) => write!(f, "{n} already exists"),
            StorageError::SystemProject => write!(f, "Can't SAVE to system project"),
            StorageError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl From<io::Error> for StorageError {
    fn from(e: io::Error) -> Self {
        StorageError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, StorageError>;

fn file_label(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.display().to_string(), |n| n.display().to_string())
}

fn link_refused(path: &Path) -> io::Error {
    let what = format!("{} is a symbolic link", file_label(path));
    io::Error::new(io::ErrorKind::PermissionDenied, what)
}

/// Whether `path` is itself a regular file, not a link to one.
fn is_real_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

fn too_large(path: &Path, size: u64) -> io::Error {
    let what = format!(
        "{} is too large ({size} bytes, the most is {MAX_FILE})",
        file_label(path)
    );
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// Reads a file of a project, which must be a regular file, not a link, nor
/// a pipe that would wait forever, of [`MAX_FILE`] bytes at most.
pub fn read_regular(path: &Path) -> io::Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(link_refused(path));
    }
    if !meta.is_file() {
        let what = format!("{} is not a file", file_label(path));
        return Err(io::Error::new(io::ErrorKind::InvalidInput, what));
    }
    if meta.len() > MAX_FILE {
        return Err(too_large(path, meta.len()));
    }
    std::fs::read(path)
}

/// Reads a file the user picked, from anywhere, so through a link too.
pub fn read_chosen(path: &Path) -> io::Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if meta.is_file() && meta.len() > MAX_FILE {
        return Err(too_large(path, meta.len()));
    }
    std::fs::read(path)
}

/// Fails unless writing to `path` would make or replace a regular file.
fn check_writable(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(link_refused(path)),
        Ok(meta) if !meta.is_file() => {
            let what = format!("{} is not a file", file_label(path));
            Err(io::Error::new(io::ErrorKind::InvalidInput, what))
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Writes a file of a project. When it replaces one, the old contents
/// move to `backup` first, if given.
fn write_with_backup(path: &Path, bytes: &[u8], backup: Option<&Path>) -> Result<()> {
    // It could not be read back.
    if bytes.len() as u64 > MAX_FILE {
        return Err(too_large(path, bytes.len() as u64).into());
    }
    check_writable(path)?;
    std::fs::create_dir_all(path.parent().expect("file in a project folder"))?;
    // A link at the backup's name is replaced, not followed.
    if let Some(backup) = backup
        && is_real_file(path)
    {
        std::fs::rename(path, backup)?;
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Writes a regular file, refusing a link in its place, which would carry
/// the write to the link's target, even to a file not there yet.
pub fn write_regular(path: &Path, bytes: &[u8]) -> io::Result<()> {
    check_writable(path)?;
    std::fs::write(path, bytes)
}

/// Checks a file name and returns it in upper case: up to 32 letters,
/// digits, `_`, `-`, `@` and `.`, not starting with `.`, and not one of
/// the [`is_reserved_name`] names. `@` may come anywhere; the backups'
/// names start with it (`@BACKUP.PRG`), and programs can read and save
/// such names (checked on hardware). A name may start with `#` too
/// (`#UPDATE-META`), which SmileBASIC 4 takes only as the first character
/// of a path, so not after a project (see [`parse_read_name`]). On
/// Windows it may not end in `.`, which the file system drops.
fn check_name(name: &str) -> Result<String> {
    let ok = (name.bytes().enumerate()).all(|(i, c)| is_name_byte(c, i) || (c == b'#' && i == 0));
    if !ok
        || name.is_empty()
        || name.len() > MAX_NAME
        || name == "#"
        || is_reserved_name(name)
        || (cfg!(windows) && name.ends_with('.'))
    {
        return Err(StorageError::BadName(name.to_string()));
    }
    Ok(name.to_ascii_uppercase())
}

/// Whether SmileBASIC 4's name parser takes `c` at index `i` of a part of
/// a path: letters, digits, `-`, `@` and `_` anywhere, and `.` after the
/// first character. A path's first character may also be `#`. Where
/// SmileBASIC 4 calls `isalnum` for characters up to U+00FF, this takes
/// ASCII only.
fn is_name_byte(c: u8, i: usize) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'@' | b'_') || (c == b'.' && i > 0)
}

/// Letters, digits, `_`, `-` and `.`, with a `.` first only if
/// `dot_first`: the rules of a project's name, which takes no `@`.
fn check_plain_name(name: &str, dot_first: bool) -> Result<String> {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    if name.is_empty()
        || name.len() > MAX_NAME
        || (!dot_first && name.starts_with('.'))
        || !name.chars().all(ok)
        || (cfg!(windows) && name.ends_with('.'))
    {
        return Err(StorageError::BadName(name.to_string()));
    }
    Ok(name.to_ascii_uppercase())
}

/// Whether SmileBASIC 4 refuses `name` as a file or project name,
/// on every system: `CON`, `PRN`, `NUL`, `AUX`, `COM1` to `COM4` and
/// `LPT1` to `LPT4`, the whole name and nothing more. `COM5` and `CON.A`
/// are fine, and so is `#CON`.
/// UNVERIFIED: that lower case (`con`) is refused too.
pub fn is_reserved_name(name: &str) -> bool {
    let is = |word: &[u8], part: &[u8]| word.eq_ignore_ascii_case(part);
    match name.as_bytes() {
        n @ [_, _, _] => [b"CON", b"PRN", b"NUL", b"AUX"].iter().any(|w| is(*w, n)),
        [a, b, c, digit] => {
            let word = [*a, *b, *c];
            (is(b"COM", &word) || is(b"LPT", &word)) && (b'1'..=b'4').contains(digit)
        }
        _ => false,
    }
}

/// A type named in front of a file's name: one of [`FileKind`], or `PNG`,
/// which only LOADG takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamedKind {
    File(FileKind),
    Png,
}

impl NamedKind {
    pub fn name(self) -> &'static str {
        match self {
            NamedKind::File(kind) => kind.name(),
            NamedKind::Png => "PNG",
        }
    }
}

/// A path split as SmileBASIC 4's name parser splits
/// `[TYPE:][/][PROJECT/]NAME`, its parts not checked further.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameParts<'a> {
    pub kind: Option<NamedKind>,
    /// `Some("")` for the workspace's `/NAME`.
    pub project: Option<&'a str>,
    /// Empty for `""`, `TXT:`, `/` and `NAME/`.
    pub name: &'a str,
}

/// Splits a path as SmileBASIC 4 does before a file command looks at it,
/// or `None` where its parser fails, which the commands report as Illegal
/// format:
/// - Only a `:` at index 3 marks a type: `TXT`, `DAT`, `GRP`, `JPG` or
///   `PNG`, in any case. Any other `:` fails (`TXT:A:B`, `AB:C`).
/// - A leading `/` names the workspace.
/// - A part has only the characters [`is_name_byte`] takes, and the first
///   part may start with `#`. A `/` after a project may end the path
///   (`NAME/`). A second `/`, or an empty part before a `/`, fails.
/// - A part may not be one of the [`is_reserved_name`] names, or `#`
///   alone, except as the workspace's file.
///
/// The commands check the parts' lengths themselves.
pub fn split_name(spec: &str) -> Option<NameParts<'_>> {
    let (kind, rest) = match spec.find(':') {
        None => (None, spec),
        Some(3) => {
            let kind = match FileKind::from_name(&spec[..3]) {
                Some(kind) => NamedKind::File(kind),
                None if spec[..3].eq_ignore_ascii_case("PNG") => NamedKind::Png,
                None => return None,
            };
            (Some(kind), &spec[4..])
        }
        Some(_) => return None,
    };
    let (workspace, body) = match rest.strip_prefix('/') {
        Some(body) => (true, body),
        None => (false, rest),
    };
    let first = (body.bytes().enumerate())
        .take_while(|&(i, c)| is_name_byte(c, i) || (c == b'#' && i == 0))
        .count();
    let (head, tail) = body.split_at(first);
    // `Some("")` for a `/` that ends the path.
    let second = match tail.strip_prefix('/') {
        _ if tail.is_empty() => None,
        Some(second) if !head.is_empty() => Some(second),
        _ => return None,
    };
    // A lone `#` after the workspace's `/` passes.
    if (head == "#" && !workspace) || is_reserved_name(head) {
        return None;
    }
    if let Some(second) = second
        && (!(second.bytes().enumerate()).all(|(i, c)| is_name_byte(c, i))
            || is_reserved_name(second))
    {
        return None;
    }
    let (project, name) = match (workspace, second) {
        (true, None) => (Some(""), head),
        (true, Some(_)) => return None,
        (false, None) => (None, head),
        (false, Some(name)) => (Some(head), name),
    };
    Some(NameParts {
        kind,
        project,
        name,
    })
}

/// The reason SmileBASIC 4's file commands refuse a name before they look
/// for the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    /// [`split_name`] fails, or there is no file name: Illegal format.
    Illegal,
    /// The project name or the file name is over [`MAX_NAME`] characters:
    /// File name is too long.
    TooLong,
}

/// Returns why the commands that name one file, such as CHKFILE, SAVE or
/// EXEC, refuse `spec`, if they do.
pub fn file_name_error(spec: &str) -> Option<NameError> {
    let Some(parts) = split_name(spec) else {
        return Some(NameError::Illegal);
    };
    let project = parts.project.map_or(0, str::len);
    if parts.name.is_empty() {
        Some(NameError::Illegal)
    } else if project > MAX_NAME || parts.name.len() > MAX_NAME {
        Some(NameError::TooLong)
    } else {
        None
    }
}

/// Returns why FILES refuses `spec` (`[TYPE:][PROJECT][/]`), if it does:
/// the same as [`file_name_error`], but a name alone is a project name,
/// and an empty string is Illegal format. `//`, the list of projects, is
/// not for this.
pub fn listing_name_error(spec: &str) -> Option<NameError> {
    let parts = match split_name(spec) {
        Some(parts) if !spec.is_empty() => parts,
        _ => return Some(NameError::Illegal),
    };
    match parts.project {
        Some(_) if !parts.name.is_empty() => Some(NameError::Illegal),
        project => (project.unwrap_or(parts.name).len() > MAX_NAME).then_some(NameError::TooLong),
    }
}

/// Whether Windows takes a name for a device, regardless of what follows its
/// first dot, rather than for a folder. Files avoid this by their type
/// letter; the folder of a project with such a name gets [`ESCAPE`] in
/// front on Windows.
fn is_windows_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    match stem.as_bytes() {
        b"CON" | b"PRN" | b"AUX" | b"NUL" => true,
        [b'C', b'O', b'M', digit] | [b'L', b'P', b'T', digit] => digit.is_ascii_digit(),
        _ => false,
    }
}

/// `name` made into one that Windows takes, for [`suggest_project_name`]:
/// no dot at the end.
fn windows_folder_name(name: String) -> String {
    let trimmed = name.trim_end_matches('.');
    match trimmed {
        "" | "#" => format!("{trimmed}PROJECT"),
        _ => trimmed.to_string(),
    }
}

/// Put in front of a project's folder name that Windows takes for a device
/// (`COM5`, `CON.A`). `@` is in no project's name, so the folder cannot
/// belong to another project.
const ESCAPE: char = '@';

/// The folder name of a project (checked, not the workspace).
fn folder_name(project: &str) -> std::borrow::Cow<'_, str> {
    match cfg!(windows) && is_windows_device(project) {
        true => format!("{ESCAPE}{project}").into(),
        false => project.into(),
    }
}

/// The project that a folder in the storage folder holds, by its name on
/// disk: the reverse of [`folder_name`].
fn folder_project(folder: &str) -> &str {
    match folder.strip_prefix(ESCAPE) {
        Some(project) if cfg!(windows) && is_windows_device(project) => project,
        _ => folder,
    }
}

/// A file named for reading: `[TYPE:][PROJECT/]NAME`, where an empty
/// project (`"/NAME"`) is the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRef {
    pub kind: FileKind,
    /// `None` for the current project.
    pub project: Option<String>,
    pub name: String,
}

impl FileRef {
    /// `TXT:NAME`, or `TXT:PROJECT/NAME` in another project.
    pub fn label(&self) -> String {
        match &self.project {
            None => format!("{}:{}", self.kind.name(), self.name),
            Some(p) => format!("{}:{p}/{}", self.kind.name(), self.name),
        }
    }
}

/// [`split_name`], failing as storage does.
fn split_checked(spec: &str) -> Result<NameParts<'_>> {
    split_name(spec).ok_or_else(|| StorageError::BadName(spec.to_string()))
}

/// The type of file named, or `default`. No file has the type `PNG:`.
fn named_kind(kind: Option<NamedKind>, default: FileKind) -> Result<FileKind> {
    match kind {
        None => Ok(default),
        Some(NamedKind::File(kind)) => Ok(kind),
        Some(kind @ NamedKind::Png) => Err(StorageError::BadKind(kind.name().to_string())),
    }
}

/// Splits `"[TYPE:][PROJECT/]NAME"` for reading; see [`FileRef`].
pub fn parse_read_name(spec: &str, default: FileKind) -> Result<FileRef> {
    let parts = split_checked(spec)?;
    let kind = named_kind(parts.kind, default)?;
    let project = match parts.project {
        None => None,
        Some("") => Some(String::new()),
        Some(project) => Some(check_project_name(project)?),
    };
    // `#` starts only a path's first part: after a project, or the
    // workspace's `/`, no name has one.
    if project.is_some() && parts.name.starts_with('#') {
        return Err(StorageError::BadName(parts.name.to_string()));
    }
    Ok(FileRef {
        kind,
        project,
        name: check_name(parts.name)?,
    })
}

/// Checks a project name: the rules of a file name, after an optional `#`
/// that marks a system project (`#SYS`). SmileBASIC 4 cannot type `#`, but
/// system projects can be copied into the folder. The `#` counts toward the
/// 32 characters.
pub fn check_project_name(name: &str) -> Result<String> {
    let rest = name.strip_prefix('#').unwrap_or(name);
    // `@` stays out of project names, so `@WORKSPACE` never clashes.
    check_plain_name(rest, false)
        .ok()
        .filter(|_| name.len() <= MAX_NAME && !is_reserved_name(name))
        .ok_or(())
        .map(|n| format!("{}{n}", &name[..name.len() - rest.len()]))
        .map_err(|_| StorageError::BadName(name.to_string()))
}

/// A legal project name close to `name`, to offer when a folder copied in
/// by hand breaks the rules.
pub fn suggest_project_name(name: &str) -> String {
    let (hash, rest) = match name.strip_prefix('#') {
        Some(rest) => ("#", rest),
        None => ("", name),
    };
    let fixed: String = rest
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' | '.' => c.to_ascii_uppercase(),
            _ => '_',
        })
        .collect();
    let room = MAX_NAME - hash.len();
    let fixed: String = fixed.trim_start_matches('.').chars().take(room).collect();
    let suggested = match fixed.as_str() {
        "" => format!("{hash}PROJECT"),
        _ if hash.is_empty() && is_reserved_name(&fixed) => format!("_{fixed}"),
        _ => format!("{hash}{fixed}"),
    };
    match cfg!(windows) {
        true => windows_folder_name(suggested),
        false => suggested,
    }
}

/// Splits `"[TYPE:]NAME"` into its type (or `default`) and checked name.
pub fn parse_file_name(spec: &str, default: FileKind) -> Result<(FileKind, String)> {
    let parts = split_checked(spec)?;
    if parts.project.is_some() {
        return Err(StorageError::BadName(spec.to_string()));
    }
    Ok((named_kind(parts.kind, default)?, check_name(parts.name)?))
}

/// Splits FILES' `"[TYPE:][PROJECT][/]"` into an optional type and
/// project.
pub fn parse_listing(spec: &str) -> Result<(Option<FileKind>, Option<String>)> {
    let parts = split_checked(spec)?;
    let kind = match parts.kind {
        None => None,
        kind => Some(named_kind(kind, FileKind::Txt)?),
    };
    // A `/` may follow the project (`TXT:NAME/`); on its own it is the
    // workspace.
    let project = match (parts.project, parts.name) {
        (None, "") => None,
        (Some(""), "") => Some(String::new()),
        (Some(project), "") | (None, project) => Some(check_project_name(project)?),
        (Some(_), _) => return Err(StorageError::BadName(spec.to_string())),
    };
    Ok((kind, project))
}

#[derive(Clone)]
pub struct Storage {
    root: Option<PathBuf>,
    project: String,
    /// The user's folder taken for a project, shared by the copies that
    /// subprograms get, so that they see the same files as written.
    folder: Option<Rc<Folder>>,
}

impl Storage {
    /// Storage under `root`, which holds one folder per project.
    pub fn new(root: PathBuf) -> Storage {
        Storage {
            root: Some(root),
            project: String::new(),
            folder: None,
        }
    }

    /// No folder: every file operation fails. For headless runs and tests.
    pub fn none() -> Storage {
        Storage {
            root: None,
            project: String::new(),
            folder: None,
        }
    }

    /// Takes `dir`, a folder outside the storage folder, for a project and
    /// switches to it; returns the project's name (see
    /// [`folder_project_name`]). A project of that name in the storage
    /// folder is out of reach meanwhile. Other projects and the workspace
    /// stay where they are.
    pub fn open_folder(&mut self, dir: &Path) -> io::Result<String> {
        let folder = Folder::open(dir)?;
        let name = folder.name.clone();
        self.folder = Some(Rc::new(folder));
        self.project = name.clone();
        Ok(name)
    }

    /// The folder [`Storage::open_folder`] opened.
    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_deref().map(|f| f.dir.as_path())
    }

    /// `project`'s folder, if it is the user's folder.
    fn folder_of(&self, project: &str) -> Option<&Folder> {
        self.folder.as_deref().filter(|f| f.name == project)
    }

    /// Forgets that a file of the user's folder was there from the start,
    /// once it is written, deleted or renamed.
    fn touched(&self, path: &Path) {
        if let Some(folder) = &self.folder
            && path.parent() == Some(folder.dir.as_path())
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
        {
            folder.untouched.borrow_mut().remove(name);
        }
    }

    /// The name on disk of a file of the user's folder that was there
    /// when it was opened and that nothing has written, deleted or renamed
    /// since; `None` for any other file. Changing such a file asks first.
    pub fn original(&self, file: &FileRef) -> Option<String> {
        let folder = self.folder_of(file.project.as_deref().unwrap_or(&self.project))?;
        let entry = folder.find(file.kind, &file.name).ok().flatten()?;
        folder.untouched.borrow().contains(&entry).then_some(entry)
    }

    /// [`Storage::original`] for an untyped file of the current project,
    /// such as its metadata.
    pub fn original_own(&self, name: &str) -> Option<String> {
        let folder = self.folder_of(&self.project)?;
        let there = is_real_file(&folder.dir.join(name));
        (there && folder.untouched.borrow().contains(name)).then(|| name.to_string())
    }

    /// The type and name that a file of the user's folder goes by, given
    /// its name on disk, if it maps to one.
    pub fn folder_file(&self, entry: &str) -> Option<(FileKind, String)> {
        let files = self.folder.as_deref()?.files().ok()?;
        let found = files.into_iter().find(|(_, _, e)| e == entry);
        found.map(|(kind, name, _)| (kind, name))
    }

    /// The current project; empty for the workspace.
    pub fn project(&self) -> &str {
        &self.project
    }

    /// Whether `name` (checked) is the workspace or an existing project.
    pub fn project_exists(&self, name: &str) -> bool {
        name.is_empty() || self.dir(name).is_ok_and(|d| d.is_dir())
    }

    /// Switches to an existing project, or to the workspace (`""`).
    pub fn set_project(&mut self, name: &str) -> Result<()> {
        let name = match name {
            "" => String::new(),
            n => check_project_name(n)?,
        };
        if !self.project_exists(&name) {
            return Err(StorageError::NotFound(name));
        }
        self.project = name;
        Ok(())
    }

    /// The folder that holds the projects.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Creates an empty project and returns its checked name.
    pub fn create_project(&self, name: &str) -> Result<String> {
        let name = check_project_name(name)?;
        let dir = self.dir(&name)?;
        if dir.exists() {
            return Err(StorageError::Exists(name));
        }
        std::fs::create_dir_all(dir)?;
        Ok(name)
    }

    /// The folder of an existing project, with its name on disk, which
    /// may break the naming rules if it was copied there by hand.
    fn existing_project(&self, name: &str) -> Result<PathBuf> {
        // The emulator may not rename or delete the user's own folder, or
        // copy it whole.
        if self.folder_of(name).is_some() {
            let what = format!("{name} is the folder of the program run from the command line");
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, what).into());
        }
        let plain = !name.is_empty()
            && name != WORKSPACE_DIR
            && name != "."
            && name != ".."
            && !name.contains(['/', '\\']);
        let dir = self.dir(name)?;
        if !plain || !dir.is_dir() {
            return Err(StorageError::NotFound(name.to_string()));
        }
        Ok(dir)
    }

    /// Renames a project and returns the new, checked name. Renaming the
    /// current project keeps it current.
    pub fn rename_project(&mut self, from: &str, to: &str) -> Result<String> {
        let old = self.existing_project(from)?;
        let to = check_project_name(to)?;
        let new = self.dir(&to)?;
        // A new name that differs only in case finds the old project itself
        // on a case-insensitive disk, so it is not checked.
        if !to.eq_ignore_ascii_case(from) && new.exists() {
            return Err(StorageError::Exists(to));
        }
        std::fs::rename(old, new)?;
        if self.project == from {
            self.project = to.clone();
        }
        Ok(to)
    }

    /// Deletes a project and its files. Deleting the current one goes back
    /// to the workspace, as on SmileBASIC 4.
    pub fn delete_project(&mut self, name: &str) -> Result<()> {
        let dir = self.existing_project(name)?;
        std::fs::remove_dir_all(dir)?;
        if name == self.project {
            self.project = String::new();
        }
        Ok(())
    }

    /// The folder of a project (checked, or `""`), which may not exist yet.
    pub fn project_dir(&self, project: &str) -> Result<PathBuf> {
        self.dir(project)
    }

    /// All access to a project goes through here, so that a link in the
    /// storage folder posing as a project, the workspace included, leads
    /// nowhere; [`Storage::projects`] does not list one either.
    fn dir(&self, project: &str) -> Result<PathBuf> {
        if let Some(folder) = self.folder_of(project) {
            return Ok(folder.dir.clone());
        }
        let root = self.root.as_ref().ok_or(StorageError::Unavailable)?;
        let dir = match project {
            "" => root.join(WORKSPACE_DIR),
            project => root.join(folder_name(project).as_ref()),
        };
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(link_refused(&dir).into());
        }
        Ok(dir)
    }

    /// The path of a typed file of a project: its type letter and name,
    /// or in the user's folder, the name it has there or, for a new file,
    /// the one it takes (see [`Folder::file_name`]).
    fn typed_path(&self, project: &str, kind: FileKind, name: &str) -> Result<PathBuf> {
        let dir = self.dir(project)?;
        let file = match self.folder_of(project) {
            Some(folder) => folder.file_name(kind, name)?,
            None => format!("{}{name}", kind.prefix()),
        };
        Ok(dir.join(file))
    }

    fn path(&self, kind: FileKind, name: &str) -> Result<PathBuf> {
        self.typed_path(&self.project, kind, name)
    }

    /// The path of a file named for reading, in its project.
    fn ref_path(&self, file: &FileRef) -> Result<PathBuf> {
        let project = file.project.as_deref().unwrap_or(&self.project);
        if !self.project_exists(project) {
            return Err(StorageError::NotFound(project.to_string()));
        }
        self.typed_path(project, file.kind, &file.name)
    }

    /// Reads a typed file of any project, by the name the lists show.
    pub fn read_in(&self, project: &str, kind: FileKind, name: &str) -> Result<Vec<u8>> {
        let path = self.typed_path(project, kind, name)?;
        read_regular(&path).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => StorageError::NotFound(format!("{}:{name}", kind.name())),
            _ => e.into(),
        })
    }

    pub fn exists_ref(&self, file: &FileRef) -> bool {
        self.ref_path(file).is_ok_and(|p| is_real_file(&p))
    }

    pub fn read_ref(&self, file: &FileRef) -> Result<Vec<u8>> {
        let path = self.ref_path(file)?;
        read_regular(&path).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => StorageError::NotFound(file.label()),
            _ => e.into(),
        })
    }

    pub fn exists(&self, kind: FileKind, name: &str) -> bool {
        self.path(kind, name).is_ok_and(|p| is_real_file(&p))
    }

    pub fn read(&self, kind: FileKind, name: &str) -> Result<Vec<u8>> {
        let path = self.path(kind, name)?;
        read_regular(&path).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => StorageError::NotFound(format!("{}:{name}", kind.name())),
            _ => e.into(),
        })
    }

    /// Writes a file. When it replaces one, the old contents become the
    /// file `backup` of the same type, if given.
    pub fn write(
        &self,
        kind: FileKind,
        name: &str,
        bytes: &[u8],
        backup: Option<&str>,
    ) -> Result<()> {
        let backup = match backup {
            Some(backup) if name != backup => Some(self.path(kind, backup)?),
            _ => None,
        };
        let path = self.path(kind, name)?;
        self.write_marked(&path, bytes, backup.as_deref())
    }

    /// [`write_with_backup`], noting the files it changes.
    fn write_marked(&self, path: &Path, bytes: &[u8], backup: Option<&Path>) -> Result<()> {
        let written = write_with_backup(path, bytes, backup);
        self.touched(path);
        if let Some(backup) = backup {
            self.touched(backup);
        }
        written
    }

    /// [`Storage::write`] of a file named with a project, which does not
    /// need to be the current one but must exist.
    pub fn write_ref(&self, file: &FileRef, bytes: &[u8], backup: Option<&str>) -> Result<()> {
        let backup = match backup {
            Some(backup) if file.name != backup => Some(self.ref_path(&FileRef {
                name: backup.to_string(),
                ..file.clone()
            })?),
            _ => None,
        };
        let path = self.ref_path(file)?;
        self.write_marked(&path, bytes, backup.as_deref())
    }

    /// Reads an untyped file of the current project (its name has no type
    /// letter), such as its metadata.
    pub fn read_project_file(&self, name: &str) -> Result<Vec<u8>> {
        self.read_file_in(&self.project, name)
    }

    pub fn write_project_file(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.write_file_in(&self.project, name, bytes)
    }

    /// Like [`Storage::read_project_file`], from any project.
    pub fn read_file_in(&self, project: &str, name: &str) -> Result<Vec<u8>> {
        let path = self.dir(project)?.join(name);
        read_regular(&path).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => StorageError::NotFound(name.to_string()),
            _ => e.into(),
        })
    }

    /// Writes an untyped file of a project, such as its metadata, whole or
    /// not at all: into a temporary file first, which then replaces it.
    pub fn write_file_in(&self, project: &str, name: &str, bytes: &[u8]) -> Result<()> {
        let dir = self.dir(project)?;
        std::fs::create_dir_all(&dir)?;
        let target = dir.join(name);
        check_writable(&target)?;
        // A leading `.` keeps the temporary file out of the listings.
        let temporary = dir.join(format!(".{name}.tmp"));
        // One left by a crash is removed; anything else there is refused,
        // and `create_new` does not follow a link that appears meanwhile.
        check_writable(&temporary)?;
        if is_real_file(&temporary) {
            std::fs::remove_file(&temporary)?;
        }
        let mut file =
            (std::fs::OpenOptions::new().write(true).create_new(true)).open(&temporary)?;
        let written = file.write_all(bytes);
        // Windows cannot rename a file that is open.
        drop(file);
        self.touched(&target);
        if let Err(e) = written.and_then(|()| std::fs::rename(&temporary, target)) {
            let _ = std::fs::remove_file(&temporary);
            return Err(e.into());
        }
        Ok(())
    }

    /// Deletes an untyped file of the current project, such as SmileBASIC
    /// 4's `META`, if it is there.
    pub fn delete_project_file(&self, name: &str) -> Result<()> {
        self.delete_file_in(&self.project, name)
    }

    /// Like [`Storage::delete_project_file`], in any project.
    pub fn delete_file_in(&self, project: &str, name: &str) -> Result<()> {
        let path = self.dir(project)?.join(name);
        if !is_real_file(&path) {
            return Ok(());
        }
        std::fs::remove_file(&path)?;
        self.touched(&path);
        Ok(())
    }

    pub fn delete(&self, kind: FileKind, name: &str) -> Result<()> {
        self.delete_in(&self.project, kind, name)
    }

    /// Whether a file is in a project, which does not need to be the
    /// current one.
    pub fn exists_in(&self, project: &str, kind: FileKind, name: &str) -> bool {
        (self.typed_path(project, kind, name)).is_ok_and(|p| is_real_file(&p))
    }

    /// Deletes a file of a project, which does not need to be the current
    /// one.
    pub fn delete_in(&self, project: &str, kind: FileKind, name: &str) -> Result<()> {
        if !self.exists_in(project, kind, name) {
            return Err(StorageError::NotFound(format!("{}:{name}", kind.name())));
        }
        let path = self.typed_path(project, kind, name)?;
        std::fs::remove_file(&path)?;
        self.touched(&path);
        Ok(())
    }

    /// Copies a file from one project to another (or the same one) under
    /// the name `to.1`, replacing a file of that name. Returns the name
    /// as checked, in upper case.
    pub fn copy_file(
        &self,
        kind: FileKind,
        (from_project, name): (&str, &str),
        (to_project, to_name): (&str, &str),
    ) -> Result<String> {
        let to_name = check_name(to_name)?;
        if !self.project_exists(to_project) {
            return Err(StorageError::NotFound(to_project.to_string()));
        }
        let from = self.typed_path(from_project, kind, name)?;
        if !is_real_file(&from) {
            return Err(StorageError::NotFound(format!("{}:{name}", kind.name())));
        }
        let to = self.typed_path(to_project, kind, &to_name)?;
        if from != to {
            check_writable(&to)?;
            std::fs::create_dir_all(to.parent().expect("file in a project folder"))?;
            std::fs::copy(from, &to)?;
            self.touched(&to);
        }
        Ok(to_name)
    }

    pub fn rename(&self, kind: FileKind, from: &str, to: &str) -> Result<()> {
        if !self.exists(kind, from) {
            return Err(StorageError::NotFound(format!("{}:{from}", kind.name())));
        }
        let (from, to) = (self.path(kind, from)?, self.path(kind, to)?);
        std::fs::rename(&from, &to)?;
        self.touched(&from);
        self.touched(&to);
        Ok(())
    }

    /// Renames a file of a project, which does not need to be the current
    /// one, and returns the new name as checked, in upper case. A file of
    /// that name already there is not replaced.
    pub fn rename_in(&self, project: &str, kind: FileKind, from: &str, to: &str) -> Result<String> {
        let to = check_name(to)?;
        if !self.exists_in(project, kind, from) {
            return Err(StorageError::NotFound(format!("{}:{from}", kind.name())));
        }
        // A new name that differs only in case finds the old file itself on
        // a case-insensitive disk, so it is not checked.
        if !to.eq_ignore_ascii_case(from) && self.exists_in(project, kind, &to) {
            return Err(StorageError::Exists(format!("{}:{to}", kind.name())));
        }
        let old = self.typed_path(project, kind, from)?;
        let new = self.typed_path(project, kind, &to)?;
        std::fs::rename(&old, &new)?;
        self.touched(&old);
        self.touched(&new);
        Ok(to)
    }

    /// Copies a project, the workspace included, to a new project named
    /// after it with the first free number on the end (`GAME2`, `GAME3`),
    /// and returns the new name.
    pub fn duplicate_project(&self, name: &str) -> Result<String> {
        let from = match name {
            "" => self.dir("")?,
            name => self.existing_project(name)?,
        };
        let base = match name {
            "" => "WORKSPACE".to_string(),
            name => suggest_project_name(name),
        };
        let free = (2..1000)
            .map(|n| {
                let n = n.to_string();
                let kept: String = base.chars().take(MAX_NAME - n.len()).collect();
                format!("{kept}{n}")
            })
            // `COM` and 2 make a name SmileBASIC 4 refuses.
            .filter(|to| check_project_name(to).is_ok())
            .find(|to| self.dir(to).is_ok_and(|d| !d.exists()))
            .ok_or_else(|| StorageError::Exists(base.clone()))?;
        let to = self.dir(&free)?;
        std::fs::create_dir_all(&to)?;
        if let Err(e) = copy_folder(&from, &to) {
            let _ = std::fs::remove_dir_all(&to);
            return Err(e.into());
        }
        Ok(free)
    }

    /// A file's size, and when it last changed in local time as
    /// `YYYY/MM/DD hh:mm:ss`, as SmileBASIC 4's file list shows them.
    pub fn file_info(&self, project: &str, kind: FileKind, name: &str) -> Option<(u64, String)> {
        let path = self.typed_path(project, kind, name).ok()?;
        let meta = std::fs::symlink_metadata(path)
            .ok()
            .filter(|m| m.is_file())?;
        let changed = chrono::DateTime::<chrono::Local>::from(meta.modified().ok()?);
        Some((meta.len(), changed.format("%Y/%m/%d %H:%M:%S").to_string()))
    }

    /// Files of a project (the current one if `None`), optionally of one
    /// type, sorted by type and name.
    pub fn list(
        &self,
        kind: Option<FileKind>,
        project: Option<&str>,
    ) -> Result<Vec<(FileKind, String)>> {
        let project = project.unwrap_or(&self.project);
        if let Some(folder) = self.folder_of(project) {
            let files = folder.files()?.into_iter();
            let files = files.filter(|(k, _, _)| kind.is_none_or(|want| want == *k));
            return Ok(files.map(|(k, name, _)| (k, name)).collect());
        }
        let dir = self.dir(project)?;
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut files = Vec::new();
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_symlink() {
                continue;
            }
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else {
                continue;
            };
            let mut chars = file_name.chars();
            let Some(prefix) = chars.next() else { continue };
            let Some(k) = FileKind::from_prefix(prefix) else {
                continue;
            };
            if kind.is_none_or(|want| want == k) {
                files.push((k, chars.as_str().to_string()));
            }
        }
        files.sort();
        Ok(files)
    }

    /// When the storage folder (`None`) or a project's folder last had a
    /// file or folder added, removed or renamed in it; `None` while it is
    /// not there. The file lists compare it to see changes that other
    /// programs made. A file written over in place leaves it unchanged.
    pub fn changed_at(&self, project: Option<&str>) -> Option<SystemTime> {
        let dir = match project {
            None => self.root.clone()?,
            Some(project) => self.dir(project).ok()?,
        };
        std::fs::metadata(dir).ok()?.modified().ok()
    }

    /// Project names, without the workspace. The user's folder is one of
    /// them, in place of a project of its name in the storage folder.
    pub fn projects(&self) -> Result<Vec<String>> {
        let root = self.root.as_ref().ok_or(StorageError::Unavailable)?;
        let mut projects: Vec<String> = self.folder.iter().map(|f| f.name.clone()).collect();
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(projects),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && let Some(name) = entry.file_name().to_str()
                && name != WORKSPACE_DIR
                && self.folder_of(folder_project(name)).is_none()
            {
                projects.push(folder_project(name).to_string());
            }
        }
        projects.sort();
        Ok(projects)
    }
}

/// The project name that a user's folder goes by: its own name in upper
/// case when that is a legal project name, or else the name that the
/// Projects window offers for a folder copied in by hand (each character
/// that is not allowed becomes `_`). A `#` at the start, which marks
/// SmileBASIC 4's own projects, becomes `_` too.
pub fn folder_project_name(folder: &str) -> String {
    let name = match folder.strip_prefix('#') {
        Some(rest) => format!("_{rest}"),
        None => folder.to_string(),
    };
    check_project_name(&name).unwrap_or_else(|_| suggest_project_name(&name))
}

/// Copies the files and the folders in `from` into `to`, which exists.
/// Anything else, a link above all, is not copied, the same as on import.
fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            std::fs::create_dir_all(&target)?;
            copy_folder(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
