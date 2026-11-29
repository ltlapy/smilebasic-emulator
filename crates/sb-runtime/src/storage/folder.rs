//! A project's folder as read from the disk: which entry holds each file,
//! in SmileBASIC 4's names or in the plain names of files copied in by
//! hand, and which name a file written there takes.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::names::check_name;
use super::{FileKind, file_label, folder_project_name, is_windows_device};

/// The forms of a name in the user's folder, in the order they win when
/// two files map to the same type and name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Form {
    /// SmileBASIC 4's form: the type letter, then the name (`THGLIB.PRG`).
    Sb4,
    /// A text file's name and `.txt` (`HGLIB.PRG.txt`).
    Txt,
    /// A text file's name alone (`HGLIB.PRG`).
    Bare,
}

/// A user's folder, outside the storage folder, used as a project (see
/// [`Storage::open_folder`]). Its files keep the names they have on disk,
/// which can be SmileBASIC 4's or plain ones. Names compare without regard
/// to case, and each file maps to one type and name at most:
///
/// - SmileBASIC 4's form, when the folder uses it (see [`Folder::open`])
///   or the file's contents are of its type (SmileBASIC 4's container, or
///   the DAT, PNG or JPEG that the emulator writes);
/// - otherwise a text file: the name before `.txt`, or the whole name.
///
/// Names that break the rules map to nothing and stay out of the lists,
/// the same as the project's metadata files. Of two files that map to one
/// name, the one in SmileBASIC 4's form wins, then the one ending in
/// `.txt`.
#[derive(Debug)]
pub(super) struct Folder {
    pub(super) dir: PathBuf,
    pub(super) name: String,
    /// Whether new files take SmileBASIC 4's names; otherwise plain names,
    /// for text files only.
    sb4: bool,
    /// Whether new plain text files end in `.txt`.
    txt: bool,
    /// The files there when the folder was opened, by their names on
    /// disk, that nothing has written, deleted or renamed since.
    pub(super) untouched: RefCell<BTreeSet<String>>,
}

/// The names of the regular files in `dir`, without links, sorted.
fn folder_entries(dir: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && let Ok(name) = entry.file_name().into_string()
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// A name ending in `.txt`, in any case, without it.
fn txt_stem(entry: &str) -> Option<&str> {
    let cut = entry.len().checked_sub(4)?;
    let suffix = entry.get(cut..)?;
    suffix.eq_ignore_ascii_case(".txt").then(|| &entry[..cut])
}

/// A name in SmileBASIC 4's form split into its type and checked name.
fn sb4_name(entry: &str) -> Option<(FileKind, String)> {
    let mut chars = entry.chars();
    let kind = FileKind::from_prefix(chars.next()?.to_ascii_uppercase())?;
    Some((kind, check_name(chars.as_str()).ok()?))
}

/// Whether a file starts the same way as SmileBASIC 4's container, or, for
/// DAT, GRP and JPG files, the way the emulator writes them.
fn starts_as(path: &Path, kind: FileKind) -> bool {
    let mut start = Vec::with_capacity(8);
    let read = std::fs::File::open(path).and_then(|f| f.take(8).read_to_end(&mut start));
    read.is_ok()
        && (start.starts_with(&[4, 0])
            || match kind {
                FileKind::Txt => false,
                FileKind::Dat => start.starts_with(crate::storage::sbfile::DATA_MAGIC),
                FileKind::Grp => start.starts_with(b"\x89PNG"),
                FileKind::Jpg => start.starts_with(&[0xFF, 0xD8]),
            })
}

impl Folder {
    /// Opens `dir` and settles how its new files are named, from the
    /// files there. It uses SmileBASIC 4's names when it holds a `META`
    /// file, a backup such as `T@BACKUP.PRG`, or a text file in
    /// SmileBASIC 4's container: these come from SmileBASIC 4 or the
    /// emulator's projects. Otherwise new text files get plain names,
    /// ending in `.txt` when at least half of the plain text files there
    /// do, and DAT, GRP and JPG files take SmileBASIC 4's names.
    pub(super) fn open(dir: &Path) -> io::Result<Folder> {
        // The folder itself may be a link, the same as the storage folder.
        let dir = std::fs::canonicalize(dir)?;
        if !dir.is_dir() {
            let what = format!("{} is not a folder", file_label(&dir));
            return Err(io::Error::new(io::ErrorKind::InvalidInput, what));
        }
        let entries = folder_entries(&dir)?;
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let sb4 = entries.iter().any(|entry| {
            entry.eq_ignore_ascii_case(crate::storage::meta::SB4_META)
                || matches!(sb4_name(entry), Some((FileKind::Txt, name))
                    if name.starts_with('@') || starts_as(&dir.join(entry), FileKind::Txt))
        });
        let mut folder = Folder {
            name: folder_project_name(name),
            dir,
            sb4,
            txt: true,
            untouched: RefCell::new(entries.iter().cloned().collect()),
        };
        if !sb4 {
            let forms: Vec<Form> = (entries.iter())
                .filter_map(|entry| folder.reading(entry).map(|(_, _, form)| form))
                .collect();
            let count = |form| forms.iter().filter(|&&f| f == form).count();
            folder.txt = count(Form::Txt) >= count(Form::Bare);
        }
        Ok(folder)
    }

    /// The type and name that the file `entry` maps to, if any, with the
    /// form of its name.
    fn reading(&self, entry: &str) -> Option<(FileKind, String, Form)> {
        if crate::storage::meta::is_meta_file(&entry.to_ascii_uppercase()) {
            return None;
        }
        if let Some((kind, name)) = sb4_name(entry)
            && (self.sb4 || starts_as(&self.dir.join(entry), kind))
        {
            return Some((kind, name, Form::Sb4));
        }
        match txt_stem(entry) {
            Some(stem) => check_name(stem).ok().map(|n| (FileKind::Txt, n, Form::Txt)),
            None => check_name(entry)
                .ok()
                .map(|n| (FileKind::Txt, n, Form::Bare)),
        }
    }

    /// The files there by type and name, sorted, with their names on disk.
    pub(super) fn files(&self) -> io::Result<Vec<(FileKind, String, String)>> {
        let entries = match folder_entries(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let mut found: Vec<_> = (entries.into_iter())
            .filter_map(|entry| {
                let (kind, name, form) = self.reading(&entry)?;
                Some((kind, name, form, entry))
            })
            .collect();
        found.sort();
        found.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        Ok(found.into_iter().map(|(k, n, _, e)| (k, n, e)).collect())
    }

    /// The name on disk of the file of this type and name, if there is one.
    pub(super) fn find(&self, kind: FileKind, name: &str) -> io::Result<Option<String>> {
        let files = self.files()?.into_iter();
        Ok((files.filter(|(k, n, _)| *k == kind && n == name))
            .map(|(_, _, e)| e)
            .next())
    }

    /// The name on disk of a file, or, for a new file, the name it takes.
    pub(super) fn file_name(&self, kind: FileKind, name: &str) -> io::Result<String> {
        Ok(self
            .find(kind, name)?
            .unwrap_or_else(|| self.new_name(kind, name)))
    }

    /// The name a new file takes, in the folder's naming style. A plain name
    /// that would map back to another name (`README.TXT` saved under that
    /// bare name would map to `README`), or to the metadata, takes the other
    /// plain form.
    fn new_name(&self, kind: FileKind, name: &str) -> String {
        let sb4 = format!("{}{name}", kind.prefix());
        if self.sb4 || kind != FileKind::Txt {
            return sb4;
        }
        // Windows takes `COM5.txt` for a device.
        if cfg!(windows) && is_windows_device(name) {
            return sb4;
        }
        let (txt, bare) = (format!("{name}.txt"), name.to_string());
        let forms = match self.txt {
            true => [txt, bare],
            false => [bare, txt],
        };
        let maps_back =
            |entry: &String| (self.reading(entry)).is_some_and(|(k, n, _)| k == kind && n == name);
        forms.into_iter().find(maps_back).unwrap_or(sb4)
    }
}
