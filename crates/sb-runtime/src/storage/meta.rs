//! A project's metadata: its title, description and icon, in the
//! emulator's own files or in SmileBASIC 4's META file.

use crate::graphics::image::{self, Image};
use crate::storage::confirm::project_label;
use crate::storage::sbfile;

/// The icon's side in pixels.
pub const ICON_SIZE: usize = 40;
pub const TITLE_CHARS: usize = 24;
pub const DESCRIPTION_CHARS: usize = 240;
/// The metadata files in the project folder: the title on the first line
/// and the description after it, and the icon as a PNG. Their names start
/// with `@`, so they never clash with SmileBASIC's typed files.
pub(crate) const META_TEXT: &str = "@META.TXT";
pub(crate) const META_ICON: &str = "@ICON.PNG";
/// SmileBASIC 4's own metadata file. It is read when the emulator's own
/// files are missing, and METASAVE removes it.
pub const SB4_META: &str = "META";

/// The project's title, description and 40x40 icon, as METAEDIT edits
/// them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    /// The project they belong to.
    pub project: String,
    /// The current project when they were loaded. METALOAD may load the
    /// metadata of another project. Switching projects drops that metadata.
    pub home: String,
    pub title: Vec<u16>,
    pub description: Vec<u16>,
    pub icon: Vec<i32>,
}

impl Default for Meta {
    fn default() -> Self {
        Meta {
            project: String::new(),
            home: String::new(),
            title: Vec::new(),
            description: Vec::new(),
            icon: vec![0; ICON_SIZE * ICON_SIZE],
        }
    }
}

/// A project's metadata from its files, which `read` returns by name: the
/// emulator's own files, or else SmileBASIC 4's META file, or else empty
/// metadata titled with the project's name (checked on hardware: the
/// title of the workspace is "[WORKSPACE]").
pub fn project_meta(project: &str, read: impl Fn(&str) -> Option<Vec<u8>>) -> Meta {
    let mut meta = Meta {
        project: project.to_string(),
        home: project.to_string(),
        title: project_label(project).encode_utf16().collect(),
        ..Meta::default()
    };
    let sb4 = read(SB4_META)
        .and_then(|bytes| sbfile::parse(&bytes).ok())
        .and_then(|file| sbfile::parse_meta(&file.body).ok());
    if let Some(sb4) = sb4 {
        meta.title = sb4.title;
        meta.description = sb4.description;
        meta.icon = sb4.icon.into_iter().map(|p| p as i32).collect();
    }
    if let Some(bytes) = read(META_TEXT) {
        let text = String::from_utf8_lossy(&bytes);
        let (title, description) = text.split_once('\n').unwrap_or((&text, ""));
        meta.title = title.encode_utf16().take(TITLE_CHARS).collect();
        meta.description = description.encode_utf16().take(DESCRIPTION_CHARS).collect();
    }
    if let Some(bytes) = read(META_ICON)
        && let Ok(icon) = image::decode(&bytes)
        && icon.pixels.len() == ICON_SIZE * ICON_SIZE
    {
        meta.icon = icon.pixels.into_iter().map(|p| p as i32).collect();
    }
    meta
}

/// Whether `name` is one of the files that hold a project's metadata.
pub fn is_meta_file(name: &str) -> bool {
    matches!(name, META_TEXT | META_ICON | SB4_META)
}

/// The emulator's files for `meta`, by name.
pub fn meta_files(meta: &Meta) -> std::result::Result<[(&'static str, Vec<u8>); 2], String> {
    let mut text = String::from_utf16_lossy(&meta.title);
    text.push('\n');
    text.push_str(&String::from_utf16_lossy(&meta.description));
    let icon = Image {
        width: ICON_SIZE,
        height: ICON_SIZE,
        pixels: meta.icon.iter().map(|&p| p as u32).collect(),
    };
    Ok([
        (META_TEXT, text.into_bytes()),
        (META_ICON, image::encode_png(&icon)?),
    ])
}
