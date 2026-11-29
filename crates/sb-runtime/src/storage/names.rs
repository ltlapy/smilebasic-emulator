//! File and project names as SmileBASIC 4 parses and checks them:
//! `[TYPE:][/][PROJECT/]NAME`, the characters each part takes, the reserved
//! names, and the errors the file commands give for a name before they
//! look for the file.

use super::{FileKind, MAX_NAME, Result, StorageError, windows_folder_name};

/// Checks a file name and returns it in upper case: up to 32 letters,
/// digits, `_`, `-`, `@` and `.`, not starting with `.`, and not one of
/// the [`is_reserved_name`] names. `@` may come anywhere; the backups'
/// names start with it (`@BACKUP.PRG`), and programs can read and save
/// such names (checked on hardware). A name may start with `#` too
/// (`#UPDATE-META`), which SmileBASIC 4 takes only as the first character
/// of a path, so not after a project (see [`parse_read_name`]). On
/// Windows it may not end in `.`, which the file system drops.
pub(crate) fn check_name(name: &str) -> Result<String> {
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
