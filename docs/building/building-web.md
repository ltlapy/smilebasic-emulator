# Building for browsers

This builds `smilebasic` as WebAssembly with Emscripten. The result is a folder of four
files that any web server can serve, and that runs in a desktop or phone browser.

The build is new. Drawing, the keyboard, DIRECT mode and the files below are checked in
Chromium; sound, gamepads, touch and phone browsers are not yet.

## Install

```sh
rustup target add wasm32-unknown-emscripten
git clone https://github.com/emscripten-core/emsdk.git
cd emsdk && ./emsdk install latest && ./emsdk activate latest
```

Emscripten 7.0.1 works. SDL builds from source for this target too, with CMake.

## Build

```sh
tools/build_web.py --emsdk <the emsdk folder> --serve
```

It writes `target/web` and, with `--serve`, serves it at <http://127.0.0.1:8766/>.
Without `--emsdk`, it takes the folder from the `EMSDK` variable, or uses the `emcc` on
`PATH` after `source emsdk_env.sh`.

| File | What it is |
|---|---|
| `index.html`, `files.js` | The page, from `web/` |
| `smilebasic.js`, `smilebasic.wasm` | The emulator, about 42 MB; most of it is the bundled fonts |

To publish it, copy the folder to a web server. It needs no special headers: the build
uses no threads.

## How it differs from the desktop build

- **One loop, kept as it is.** The window's loop never returns, and a page must give the
  browser its turn. Asyncify does that at each present and each wait.
- **The window is the page.** It fills the browser window and follows its size. The menu
  leaves out Quit, Open projects folder, the window sizes and the separate editor window.
- **No second thread.** The frames that the standby thread runs while the main thread is
  blocked ([frame-thread.md](../development/frame-thread.md)) do not run. The JIT is off.
- **Add `?software` to the address** to draw with SDL's software renderer in place of
  WebGL.

## Files

The emulator's data folder is kept in the browser's IndexedDB, for this site and this
browser only. Clearing the site's data removes it, and some browsers clear sites that go
unused, so keep a backup of what matters.

The **Files** button at the top right saves and loads that folder as a `.zip`:

- **Save a backup** downloads the `projects` and `resources` folders and `settings.txt`.
- **Load a .zip file**, or dropping one on the page, adds its files over those of the same
  name and restarts the emulator. Files outside those folders are left out.

The `.zip` has the layout of the desktop's data folder, so a zip of its `projects` and
`resources` folders moves projects and imported resources
([importing.md](../using/importing.md)) to the browser, and a backup unpacks back there.

Not working yet: the project manager's Import and Export, and the settings that choose a
file (fonts, SoundFont, editor colors). They open the system's file dialogs, which a page
does not have.
