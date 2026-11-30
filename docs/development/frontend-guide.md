# Working on the frontend

This document is for anyone changing `crates/sb-sdl`. It covers where the
window's code and state are, where new code goes, and how to check a change to
it. [working-notes.md](working-notes.md) has what holds for the whole
repository; this adds what is specific to the frontend.

## The source tree

`crates/sb-sdl/src` has `main.rs` (start-up, `frontend()` and the helpers
the loop alone uses), `bench.rs` (`SB_UI_BENCH`), `audio.rs` (the sound
device and the SoundFont), `console.rs` (the console of a Windows build),
`web.rs` (the bridge to the browser's page), and six folders:

| Folder | What it holds |
|---|---|
| `frontend/` | The loop's bookkeeping: the screens and their order (`screens.rs`), what they do with an event (`events.rs`, `events/`), where a program returns (`home.rs`), running frames (`frames.rs`), pacing, the standby thread, placement, the windows' sizes, the clipboard, and the drawing of each window's UI (`draw.rs`) |
| `input/` | What programs read of controllers, keys and the mouse (`controls.rs`, `controls/typing.rs`), what the frontend keeps of them (`inputs.rs`), what keys stand for (`keys.rs`), the pad's repeat, the Simple UI's hotkeys (`hotkeys.rs`) and the right-stick mouse |
| `render/` | Renderers and their recovery, the frame textures, the GPU path (`gpu.rs`, `gpu/`), the layers drawn over the screens and the drawn cursor |
| `ui/` | Drawing at display resolution (`ui.rs` itself) and what the windows share: dialogs and buttons, the menu bar, the right-click menu, the text field, the notices |
| `windows/` | The emulator's own windows: Projects (`projects.rs`, `projects/`) and its viewers, the package window, the Simple UI (`simple_ui.rs`, `simple_ui/`), the file dialogs, settings, shortcuts, licenses, colors, and a program's DIALOG |
| `editor/` | The editor's layout, the help and the index beside it (`side_panel.rs`), the debugger and its panel (`debug_panel.rs`, `debug_panel/`) |

A folder is a module: `frontend.rs` beside `frontend/` lists its files.
Paths name the folder (`crate::render::gpu::Paths`); nothing is re-exported
to shorten them.

## The loop

`frontend()` in `main.rs` is the window's loop. Each iteration does this,
in this order:

1. Replaces a renderer that failed, and notices a wake from a suspend.
2. Lets the bench act (`SB_UI_BENCH`, see [benchmarking.md](../performance/benchmarking.md)).
3. Works out where things go in the windows.
4. Handles the events.
5. Runs the program's frames (`run_frames`).
6. Tidies up: notices, dialogs the machine asks for, settings to save.
7. Asks the `Pacer` whether to draw, and if so draws and presents.
8. Waits for the next frame.

An iteration is not always one frame. It usually runs one frame of the
program, but it runs none while the program is paused and several when the
program has to catch up. It may also skip drawing. "Iteration" refers to the
loop, and "frame" refers to the program.

## Where state lives

The loop's state is in structs, grouped by purpose. A new piece of state
goes into the struct it belongs to. Add a local to `frontend()` only if no
struct fits.

| Struct | Module | Holds |
|---|---|---|
| `Screens` | `frontend/screens.rs` | The emulator's own windows and dialogs: the dialog, Projects, the file dialogs, settings, shortcuts, licenses, colors, the Simple UI's list, pause menu and welcome screen, a project package from the browser's page |
| `Home` | `frontend/home.rs` | Where Projects and the game list were left, and the program to restart, for the return to them when a program ends |
| `Inputs` | `input/inputs.rs` | Controllers, typing, the pad's repeat, the drag, the + button's hold |
| `Debugger` | `editor/debugger.rs` | The debugger's panel, its menu, the stop it last showed |
| `SidePanel` | `editor/side_panel.rs` | The help or the index beside the editor |
| `Overlays` | `render/overlays.rs` | The layers drawn over the screens, and the drawn cursor |
| `Held` | `render/textures.rs` | Textures kept in addition to the main frame texture, and what the frame textures hold |
| `gpu::Paths` | `render/gpu.rs` | The GPU paths for the main screens and for a subprogram's screen |
| `Pacer` | `frontend/pacing.rs` | The frame clock, the cost of a drawing, the skipped drawings |

## Where code goes

| To add or change | Go to |
|---|---|
| What a screen does with an event | `frontend/events.rs`: one function per screen, given `Ctx` |
| What an event does to the windows and the renderer before any screen gets it: renderer resets, focus, closing a window, raising a blocked one | `events::before::before_screens` (`frontend/events/before.rs`) |
| What a key or a click does that no screen took: in the program, the editor, the debugger's panel, DIRECT mode, on the menu bar | `events::below::below_screens` (`frontend/events/below.rs`), in the place its order gives |
| What a menu bar item does | `events::actions::menu_action` (`frontend/events/actions.rs`) |
| A key that does what a menu item does | The key gives the `Action` (`debug_key`, `events::below::editor_ctrl_action`), `below_screens` returns it, and the loop calls `menu_action` |
| The Simple UI's hotkeys (Select+A, Select+Start, F8) | `events::pause_hotkeys`; what they remember between events is `input/hotkeys.rs` |
| The screen a program returns to when it ends, after Projects, the game list or a package ran it, and the wait for A after its error | `frontend/home.rs` (`Home::follow`, `Home::waiting_event`) |
| Running the program's frames in an iteration, and the guard against a panic in one | `frontend/frames.rs` (`run_frames`, `FrameGuard`) |
| Whether Select is held | `stick_mouse::Select` (`input/stick_mouse.rs`), the only place that follows it |
| What a key stands for: a slot, a line command, an INKEY$ code | `input/keys.rs` |
| Ctrl+Shift+F12 (the Simple UI) and Ctrl+Shift+F11 (fullscreen) | `events::window_mode_keys` |
| The debugger's keys and commands, and the right-click menus on the editor and the panel | `editor/debugger.rs` (`debug_key`, `debug_action`, `panel_menu`, `editor_menu`, `choose`) |
| What the debugger's panel shows of the stopped program | `debugger::debug_view` |
| Uploading the frame to the main window's texture | `upload_frame` in `render/textures.rs` |
| Drawing a subprogram's screen | `draw_sub_screen` in `render/textures.rs` |
| Making a renderer, the wait while none can start, the editor's own window | `render/renderer.rs` (`make_canvas`, `new_renderer`, `EditorWindow`) |
| A bench action, `at=ITERATION:WHAT` | `bench::act`; `sleep:` stays in the loop, which lends the machine meanwhile. What the bench opens once set up is `bench::open` |
| The buttons of a dialog, a window or a program's DIALOG | `dialog::Buttons` in `ui/dialog.rs` |
| What a dialog and a program's DIALOG lay out and draw the same way | The functions at the end of `ui/dialog.rs` (`draw_window`, `draw_lines`, `wrap_lines`, ...) |
| Text cut to a width, or wrapped to it | `ui::fit`, `ui::wrap` |
| What the UI looks like on a frame | `draw::Ui::draw` (`frontend/draw.rs`) |
| Copying layers to a window | `Overlays::copy_main`, `copy_editor` |
| Where something goes in a window, or which pixel the pointer is over | `frontend/placement.rs` |
| When to draw, how long a frame may run | `frontend/pacing.rs` |
| The window's size, shape, which window takes input | `frontend/window.rs` |
| A notice in the bottom right corner | `ui/corner.rs` |

A new screen needs a field in `Screens`, a variant of `screens::Kind`, a
handler in `frontend/events.rs`, and its drawing in `draw::Ui::draw`. The variant's
place in `Kind::ORDER` and its `Group` say when it gets an event; the
compiler then asks for its answers in `Screens::is_open`, `Kind::dims`,
`Kind::pauses`, `Kind::belongs`, `Screens::set_size` and the loop's
`match screens.taking(...)`, where its handler goes. A new layer or texture that lives on the renderer needs its
line in `Overlays::forget` or `Held::forget_device`. Without it, the layer
or texture survives the loss of its renderer.

## What stays in the loop, and why

The loop keeps the order of the event handling, and the state that lives
on the renderer.

- **The order of the screens.** The loop first lets
  `events::before::before_screens` act on an event, then offers it to the
  screens in three groups, with its own handling between them, and ends
  with `events::below::below_screens`. Moving a block moves a priority.
- **The window's own events.** Renderer resets, focus and raising a window
  touch the canvas, the textures and the windows at the same time.
  `before_screens` gets them lent in `Before`; the canvas, the main frame
  texture and the windows stay locals of the loop.

The arms of the `match event` in `events::below::below_screens` decide by key,
window and state who gets an event that no screen took. Their order and
their guards are the behavior. An arm is a few lines; keep it short, and
put anything longer in a function it calls. What the arms read of the loop
comes in `Below` and `Where`, worked out once for the event; a new arm that
needs more adds a field there.

The main frame's texture and its kind are still locals of `frontend()`,
handed to `upload_frame`. They are replaced together with the renderer,
and their place among the locals decides when they are dropped (see
"Drop order" below).

The loop has five local macros (`drawing!`, `lend!`, `stick_role!`, `cx!`,
`choosers!`). Each exists because a function could not borrow what it
needs. Do not add a sixth: group the state it would capture into a struct
and pass that.

## Drop order

Rust drops locals in reverse order of declaration, and nothing checks that
a texture goes before its renderer. In `frontend()`, a variable that holds
textures is declared after the canvas and the window they belong to:
`textures` comes after `editor_gfx` because some of its textures belong to
the editor window. Destroying a texture after its renderer is a use after
free. SDL hides it by default, and `SDL_INVALID_PARAM_CHECKS=1` shows it.
`tests/editor_window.rs` quits with that variable set.
When state that owns textures moves to a new struct or a new place, keep
that order.

## Things that look the same and are not

- **`screens.any()` at different points of an iteration.** The events between two
  calls open and close windows. Ask where the loop asks; do not cache one
  answer for the iteration.
- **The order in which screens get an event.** `screens::Kind` lists it:
  the pause menu first, then a dialog, the welcome screen, and so on down
  to the program. A screen that takes the event ends its handling. The
  loop offers the event in three groups, with its own handling between
  them; moving a block moves a priority. The drawing order in
  `draw::Ui::draw` is separate and not the reverse of this one.
- **A key and its menu item.** Most are the same and share `menu_action`.
  F1 is not: in DIRECT mode it shows the help over the screen and leaves
  the editor closed, while the menu item opens the editor. Before merging
  two paths, compare their guards and bodies line by line.
- **A menu item's check for the editor.** `menu_action` opens the editor
  first for items that need it. A key arm that requires the editor's focus
  never reaches that branch, so the two agree; a new caller may not.

## Checking a change

[working-notes.md](working-notes.md#checking-a-change) says what to run and
how a comparison of two builds goes wrong. For the frontend, the comparison
is of pictures: run the emulator headless and compare shots of the old
build and the new build.

```
SDL_VIDEO_DRIVER=offscreen SDL_AUDIO_DRIVER=dummy XDG_DATA_HOME=SCRATCH \
SB_UI_BENCH="load=PROJECT/PROGRAM,editor,menu,at=100:click:20:10,shot=OUT,novsync,frames=200" \
smilebasic
```

`at=ITERATION:` presses keys (`key:ctrl+S`), controller buttons (`pad:a`,
`padup:a`), and uses the mouse (`click:X:Y`, `rclick`, `dclick`, `press`,
`drag`, `release`, `move`, `wheel:X:Y:N`); [benchmarking.md](../performance/benchmarking.md)
lists the rest. A scene is one such line. A change is checked by several dozen
of them, each run on both builds, with the shots compared byte for byte.

`tools/ui_compare/compare.sh` does that for the scenes in `scenes.txt`
beside it, with the programs in its `PERF` folder:

```
tools/ui_compare/compare.sh BEFORE AFTER OUT_DIR [NAMES_REGEX]
```

`BEFORE` and `AFTER` are the two binaries. Build the old one from a clean
checkout of its commit: a build made with the new changes still in the tree
is the new build, and the script refuses two equal binaries. A full run
takes about 15 minutes, and a build running at the same time changes the
timing of some scenes. When a change touches a screen no scene reaches, add
a scene.

Notes on scenes:

- A program named `TEST` is the file `TTEST` in its project folder. With
  the wrong name the bench prints "could not run" and the scene shows an
  idle screen.
- Beside `PERF`, the projects `RUNS` and `STOPS` have a `MAIN.PRG` that
  ends after 40 frames, by `END` and by an error, for the scenes of
  `frontend/home.rs`. `@PKG@` in a scene stands for a copy of the folder `PKG`,
  for `package=`.
- A scene meant for a running program needs one that waits in a `VSYNC`
  loop and shows a still picture. `BUTTON()` without an argument is an
  error, and the program stops there.
- Copy both binaries to one folder. A binary in `target/debug` behaves
  differently in the bench from a copy elsewhere.
- DIRECT mode's banner, Help > About and the Simple UI's pause menu print
  the commit. `shothash.py` skips the pixels of the banner and the pause menu;
  a scene that ends on About differs between two builds even with no other
  change, unless both were built with the same `SB_COMMIT`.
- A scene that opens something in the first iterations shows the state the
  program reached in its first frame. Let the program settle first
  (`at=60:menu` in place of `menu`).
- Two runs of one build differ in about one scene in a hundred over a long
  run: a blinking text cursor's phase moves when an event lands an iteration
  later. Run a scene that differed again by itself, and keep the output of
  the run that differed.
- When a program takes about as long per iteration as a frame allows, the
  scene's result depends on the computer's load.

The offscreen driver draws with the desktop's GPU. A change to the loop's
timing or to the GPU path also needs a run on the slowest target, which the
bench cannot stand in for.

## Traps in what we build on

- The sdl3 crate's `push_event` refuses the renderer's events
  (`RenderTargetsReset`, `RenderDeviceReset`) and returns an error. Push
  them with `push_render_event`, which writes a raw SDL event.
- `let _ = fallible()` hid that error: the wake from a suspend
  pushed a reset that never arrived, and two bench actions did nothing.
  Before discarding a result, be sure a failure there cannot matter, and
  check once that the call succeeds.
- A bench action that simulates a fault is only as good as its delivery.
  When a scene with a fault gives the same picture as one without, find out
  whether the fault happened.
