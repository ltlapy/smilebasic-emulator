//! The system's clipboard: what programs reach through CLIPBOARD, and the
//! editor's copy, cut and paste.

use sb_runtime::machine::Machine;
use sdl3::clipboard::ClipboardUtil;

use crate::ui::toast::Toasts;

/// The computer's clipboard, for CLIPBOARD. SDL's clipboard belongs to the
/// main thread, so on the standby thread CLIPBOARD reads the text last read
/// or set, and a text set there waits for [`Clipboard::settle`].
///
/// [`Clipboard::settle`]: sb_runtime::commands::env::Clipboard::settle
pub struct SystemClipboard {
    sdl: ClipboardUtil,
    main: std::thread::ThreadId,
    last: String,
    unsent: bool,
}

impl SystemClipboard {
    pub fn new(sdl: ClipboardUtil) -> SystemClipboard {
        SystemClipboard {
            sdl,
            main: std::thread::current().id(),
            last: String::new(),
            unsent: false,
        }
    }

    fn on_main(&self) -> bool {
        std::thread::current().id() == self.main
    }
}

impl sb_runtime::commands::env::Clipboard for SystemClipboard {
    // An empty or unreadable clipboard reads as an empty string.
    fn text(&mut self) -> String {
        if self.on_main() {
            self.settle();
            self.last = self.sdl.clipboard_text().unwrap_or_default();
        }
        self.last.clone()
    }

    fn set_text(&mut self, text: &str) {
        self.last = text.to_string();
        self.unsent = true;
        self.settle();
    }

    fn settle(&mut self) {
        if self.unsent && self.on_main() {
            self.unsent = false;
            let _ = self.sdl.set_clipboard_text(&self.last);
        }
    }
}

/// Pastes the clipboard's text into the editor, or types it.
pub fn paste(machine: &mut Machine, clipboard: &ClipboardUtil, toasts: &mut Toasts) {
    match clipboard.clipboard_text() {
        Ok(text) => machine.paste(&text),
        Err(e) => toasts.push(format!("Could not paste: {e}")),
    }
}

/// Ctrl+C and Ctrl+X in the editor.
pub fn copy_selection(
    machine: &mut Machine,
    clipboard: &ClipboardUtil,
    toasts: &mut Toasts,
    cut: bool,
) {
    let editor = machine.edit();
    let text = if cut { editor.cut() } else { editor.copy() };
    if let Some(Err(e)) = text.map(|t| clipboard.set_clipboard_text(&t)) {
        toasts.push(format!("Could not copy: {e}"));
    }
}
