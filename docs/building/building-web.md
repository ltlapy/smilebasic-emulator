# Building for browsers

This builds `smilebasic` as WebAssembly with Emscripten. The result is a folder of files
that any web server can serve, and that runs in a desktop or phone browser.

The build of the latest release is at <https://ltlapy.github.io/smilebasic-emulator/>.

The build is new. Drawing, the keyboard, DIRECT mode, the files and the touch controller
below are checked in Chromium on a PC; sound, gamepads and phones themselves are not yet.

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

To try it on a phone, add `--host 0.0.0.0`: the page is then served to your network, and
the tool prints the address to open. Anyone on that network can open it meanwhile.

| File | What it is |
|---|---|
| `index.html`, `page.js`, `files.js`, `pad.js` | The page, from `web/` |
| `smilebasic.js`, `smilebasic.wasm` | The emulator, about 10 MB |
| `GeneralUser-GS.sf2`, `GeneralUser-GS-LICENSE.txt` | The bundled SoundFont, 32 MB, and its license. The page fetches it as a file of its own, so that it is not in memory twice. Without it the emulator starts and plays no music |
| `THIRD-PARTY-NOTICES.txt` | The licenses of the crates, SDL, fonts and SoundFont in the build |

To publish it, copy the folder to a web server. It needs no special headers: the build
uses no threads.

## The published page

`.github/workflows/pages.yml` runs this build on GitHub Actions and publishes the folder
to GitHub Pages. It runs when a release tag (`v*`) is pushed, and by hand from the Actions
tab. The `github-pages` environment of the repository has to allow `v*` tags to deploy.

## How it differs from the desktop build

- **One loop, kept as it is.** The window's loop never returns, and a page must give the
  browser its turn. Asyncify does that at each present and each wait.
- **The page sizes the window.** The canvas is the largest 16:9 that fits above the bar,
  on a gray page, and follows the browser window's size. **Hide UI** in the bar gives
  it all of the browser's window; the bar then shows when the pointer reaches the bottom
  edge. The menus leave out Quit, Open projects folder, the window sizes
  and the separate editor window.
- **A bar below the screen** has what only the page can do, and a few keys as buttons: Run
  (F5), Stop (Pause) and Projects (F12), which a browser may keep for itself, Settings, then
  Files, Restart, Hide UI and Fullscreen. The emulator's own menu bar is still there.
- **No second thread.** The frames that the standby thread runs while the main thread is
  blocked ([frame-thread.md](../development/frame-thread.md)) do not run. The JIT is off.
- **Add `?software` to the address** to draw with SDL's software renderer in place of
  WebGL.

## Touch screens

On a device whose pointer is a finger, the page starts the emulator with the Simple UI,
which needs no keyboard, and draws a controller: a stick, the + Control Pad, A B X Y, L, R,
ZL, ZR, + and -. The page adds it to the browser's list of gamepads, so the emulator reads
it as any controller, and a real one works beside it.

- Held sideways, the screen fills the window and the controller lies over its sides. Held
  upright, the screen is at the top and the controller under it.
- Of the two buttons between - and +, the left one shows the bar, which then has Pause
  menu (F8) in place of the desktop's buttons. Fullscreen takes the whole page there, to
  keep the controller.
- The right one hides the controller and shows it again, for a program that takes touches
  itself. The page remembers the choice.
- There is no keyboard on the screen yet: a program that asks for typed text needs a
  connected keyboard.

Add `?touch` to the address to get this page on a PC, or `?desktop` to get the other on a
touch device.

## Opening a project from a link

Add `?project=` and the address of a `.zip` of a project to the page's address, and the
page fetches it and asks what to do with it. The `.zip` is what Export in the Projects
window downloads: the project's folder with SmileBASIC 4's files. Its name becomes the
project's name.

Nothing runs until you choose:

- **Run** runs it apart from your projects. The program sees only its own folder. What it
  saves is gone when you exit or close the page, unless you choose **Add to Project
  library** in the window that shows when the program ends. That window also has
  **Restart** and **Exit to DIRECT mode** (in the Simple UI, **Exit to game list**).
- **Import and Run** makes it one of your projects and runs it. Where a project of that
  name exists, it asks whether to update it, rename the new one, or cancel.

A project's files may hold 50 MiB, 4096 files and 8 levels of folders; the page and the
emulator each check. The site that holds the `.zip` has to allow other pages to fetch its
files (CORS). A file on the same site as the page always works. Where a site does not
allow it, download the file and use Import in the Projects window.

A project that uses SmileBASIC 4's own sprites, fonts or instruments needs the resources
imported in the browser that opens the link ([importing.md](../using/importing.md)).

## Resources from a link

Add `resources=` and the address of a `.zip` to the page's address, and a browser that
holds no resources of its own fetches them before the emulator starts. The `.zip` holds a
`resources` folder, as a backup from the Files button does, or the resource files alone.
It may unpack to 256 MiB, and the site that holds it has to allow other pages to fetch its
files, as for a project.

The link's resources are kept apart from your own and never replace them: Import and a
backup neither see nor change them. The browser keeps those of the last link, so that it
fetches them once.

A browser that holds resources of its own uses those and fetches nothing. To put the
link's first:

- The Files panel shows **Use the link's resources ahead of mine** while the address
  names some. The choice is remembered.
- `resources-first` in the address does the same for that address.

Each file then comes from the link where the link has it, and from your own otherwise: a
link with only the instruments leaves your font and sprites in use. Both parameters go
with `project=`, as in `?resources=res.zip&project=game.zip`.

## Files

The emulator's data folder is kept in the browser's IndexedDB, for this site and this
browser only. Clearing the site's data removes it, and some browsers clear sites that go
unused, so keep a backup of what matters.

The **Files** button in the bar saves and loads that folder as a `.zip`:

- **Save a backup** downloads the `projects` and `resources` folders and `settings.txt`.
  It leaves out `chosen`: choose those files again after loading a backup elsewhere.
- **Load a .zip file**, or dropping one on the page, adds its files over those of the same
  name and restarts the emulator. Files outside those folders are left out.

The `.zip` has the layout of the desktop's data folder, so a zip of its `projects` and
`resources` folders moves projects and imported resources
([importing.md](../using/importing.md)) to the browser, and a backup unpacks back there.

## File dialogs

A page cannot open the system's file dialogs, so the page stands in for them. Where the
desktop build would open one, the page shows a small window with a button that opens the
browser's own chooser.

| In the emulator | In the page |
|---|---|
| Projects: Import | Choose the project's folder, or a `.zip` of it |
| Projects: Export | The project downloads as `NAME.zip`, in SmileBASIC 4's files |
| A project's icon, the editor colors' Import | Choose a file |
| The editor colors' Export | `editor-colors.txt` downloads |
| Settings: SoundFont, the editor's extra font | Choose a file; it is kept in the data folder's `chosen` folder, since the setting names it |

A phone's browser cannot choose a folder, and the button for it is left out there.
