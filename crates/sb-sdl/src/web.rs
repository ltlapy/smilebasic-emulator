//! The bridge between the browser (WebAssembly) build and the browser's
//! page that runs it (`web/page.js`). The browser has no file dialogs of
//! the system's: the page lets the user choose files, puts them into the
//! emulator's file system and says where, and it downloads what the
//! emulator wrote for it. Its bar also asks for the settings window, which
//! no key opens.
//!
//! On other systems nothing here is reached; the calls sit behind
//! [`IN_BROWSER`].

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Whether this is the browser build.
pub const IN_BROWSER: bool = cfg!(target_os = "emscripten");

/// Where the page leaves the bundled SoundFont, which this build does not
/// hold: `web/page.js` has the same path.
#[cfg_attr(not(target_os = "emscripten"), allow(dead_code))]
pub const BUNDLED_SOUND_FONT: &str = "/tmp/GeneralUser-GS.sf2";

/// The folder to read the resources from when the page put the resources
/// of a link ahead of the user's own (`web/page.js`): it holds each of the
/// link's files, and each of the user's that the link has none of.
pub fn resources() -> Option<PathBuf> {
    match IN_BROWSER {
        true => std::env::var_os("SB_WEB_RESOURCES").map(PathBuf::from),
        false => None,
    }
}

/// What the browser's page lets the user choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// A file with one of these extensions, such as `".png,.jpg"`; empty
    /// for any file.
    File(&'static str),
    /// The same, kept across restarts: a setting will name its path.
    KeptFile(&'static str),
    /// A folder, or a .zip of one.
    Folder,
}

type Then = Box<dyn FnOnce(PathBuf)>;

thread_local! {
    static WAITING: RefCell<HashMap<u32, Then>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u32> = const { Cell::new(1) };
    static SETTINGS_ASKED: Cell<bool> = const { Cell::new(false) };
    static PACKAGE: RefCell<Option<(PathBuf, String)>> = const { RefCell::new(None) };
}

fn next_id() -> u32 {
    NEXT.with(|next| next.replace(next.get().wrapping_add(1)))
}

/// Asks the page for a file or folder, under the heading `title`. `then`
/// gets its path in the emulator's file system, if the user chooses one.
pub fn pick(pick: Pick, title: &str, then: impl FnOnce(PathBuf) + 'static) {
    let id = next_id();
    WAITING.with(|waiting| waiting.borrow_mut().insert(id, Box::new(then)));
    let (kind, accept) = match pick {
        Pick::File(accept) => ("file", accept),
        Pick::KeptFile(accept) => ("kept", accept),
        Pick::Folder => ("folder", ""),
    };
    let (accept, title) = (js_string(accept), js_string(title));
    run_script(&format!("sbPage.pick({id}, '{kind}', {accept}, {title})"));
}

/// An empty folder for files that the page is to download.
pub fn outbox() -> std::io::Result<PathBuf> {
    let folder = PathBuf::from(format!("/tmp/sb-page/out-{}", next_id()));
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// Has the page download the file at `path`, or the files under the
/// folder there as a .zip named `name`, then remove it.
pub fn download(path: &Path, name: &str) {
    let (path, name) = (js_string(&path.to_string_lossy()), js_string(name));
    run_script(&format!("sbPage.download({path}, {name})"));
}

/// Whether the page's bar asked for the settings window since the last
/// call.
pub fn settings_asked() -> bool {
    SETTINGS_ASKED.with(|asked| asked.replace(false))
}

/// The longest text about a package's source that is kept, in
/// characters.
const MOST_SOURCE: usize = 512;

/// Queues a project package for the frontend: the folder at `path`, with
/// `source`, the text that says where it came from. A newer request
/// replaces one not yet taken. The bench calls this too, to check the
/// windows without a browser.
pub fn ask_package(path: PathBuf, source: &str) {
    let source = source.chars().take(MOST_SOURCE).collect();
    PACKAGE.with(|package| *package.borrow_mut() = Some((path, source)));
}

/// The project package the browser's page handed over since the last
/// call, with the text that says where it came from.
pub fn package_asked() -> Option<(PathBuf, String)> {
    PACKAGE.with(|package| package.borrow_mut().take())
}

/// `text` as a JavaScript string literal.
fn js_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            // The line ends of JavaScript, and what could end a string.
            c if c < ' ' || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(target_os = "emscripten")]
fn run_script(script: &str) {
    unsafe extern "C" {
        fn emscripten_run_script(script: *const std::ffi::c_char);
    }
    let Ok(script) = std::ffi::CString::new(script) else {
        return;
    };
    // SAFETY: the script is a NUL-terminated string that outlives the
    // call, and the page's functions it names only start work for later.
    unsafe { emscripten_run_script(script.as_ptr()) };
}

#[cfg(not(target_os = "emscripten"))]
fn run_script(_script: &str) {}

/// The page's answer to [`pick`]: the user chose what is now at `path`.
/// Called by `web/page.js`.
///
/// # Safety
///
/// `path` is a NUL-terminated string, valid for the call.
#[cfg(target_os = "emscripten")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_web_picked(id: u32, path: *const std::ffi::c_char) {
    // SAFETY: the caller's promise.
    let path = unsafe { std::ffi::CStr::from_ptr(path) };
    let then = WAITING.with(|waiting| waiting.borrow_mut().remove(&id));
    if let (Some(then), Ok(path)) = (then, path.to_str()) {
        then(PathBuf::from(path));
    }
}

/// The user closed the page's chooser for [`pick`] without choosing.
/// Called by `web/page.js`.
#[cfg(target_os = "emscripten")]
#[unsafe(no_mangle)]
pub extern "C" fn sb_web_canceled(id: u32) {
    WAITING.with(|waiting| waiting.borrow_mut().remove(&id));
}

/// The page's bar asks for the settings window. Called by `web/page.js`.
#[cfg(target_os = "emscripten")]
#[unsafe(no_mangle)]
pub extern "C" fn sb_web_settings() {
    SETTINGS_ASKED.with(|asked| asked.set(true));
}

/// The browser's page hands over a project package that it unpacked into
/// the folder at `path`, with `source`, the text that says where it came
/// from, such as the link. The frontend shows it before anything runs.
/// Called by `web/page.js`.
///
/// # Safety
///
/// `path` and `source` are NUL-terminated strings, valid for the call, or
/// null.
#[cfg(target_os = "emscripten")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_web_package(
    path: *const std::ffi::c_char,
    source: *const std::ffi::c_char,
) {
    if path.is_null() {
        return;
    }
    // SAFETY: the caller's promise, and `path` is not null.
    let path = unsafe { std::ffi::CStr::from_ptr(path) };
    let source = match source.is_null() {
        true => String::new(),
        // SAFETY: the caller's promise, and `source` is not null.
        false => unsafe { std::ffi::CStr::from_ptr(source) }
            .to_string_lossy()
            .into_owned(),
    };
    if let Ok(path) = path.to_str() {
        ask_package(PathBuf::from(path), &source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_is_taken_once_and_its_source_is_cut() {
        ask_package(PathBuf::from("/tmp/a"), "old");
        ask_package(PathBuf::from("/tmp/b"), &"x".repeat(2000));
        let (path, source) = package_asked().unwrap();
        assert_eq!(path, PathBuf::from("/tmp/b"), "the newer one");
        assert_eq!(source.chars().count(), MOST_SOURCE);
        assert_eq!(package_asked(), None);
    }

    #[test]
    fn strings_cannot_leave_their_quotes() {
        assert_eq!(js_string("GAME"), "\"GAME\"");
        assert_eq!(js_string("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(js_string("a\nb\u{2028}"), "\"a\\u000ab\\u2028\"");
        assert_eq!(js_string("한글"), "\"한글\"");
    }

    #[test]
    fn each_request_has_its_own_number() {
        let (a, b) = (next_id(), next_id());
        assert_ne!(a, b);
    }
}
