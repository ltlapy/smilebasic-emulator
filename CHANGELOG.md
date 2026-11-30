# Changelog

What changed for users in each release. The newest release is first.

## 0.1.1 (2026-11-30)

### Added

- The emulator runs in a browser, on a PC or a phone:
  <https://ltlapy.github.io/smilebasic-emulator/>. The page keeps projects in
  the browser, saves and loads them as a `.zip`, draws a controller on touch
  screens, and opens a project that a link names. See
  [building-web.md](docs/building/building-web.md).
- Help > Licenses shows the emulator's licenses and those of the fonts,
  SoundFont, crates and SDL in it. The Simple UI has it in the menu over the
  game list.
- File > New erases the program in one slot or in all of them, like `NEW`. It
  asks first when a slot has unsaved changes.
- Run > "Clear screen and stop sound" clears the screens and stops the sound,
  and DIRECT mode starts over at the top. It is disabled while a program runs.
- The settings, the keyboard shortcuts, and the windows of Ctrl+S and Ctrl+L
  have buttons for closing, saving and loading, which only keys did before.
- The error that stops a program also shows in a notice at the bottom of the
  window, since a program's console layout can push the message off the
  screen.

### Changed

- The setting "Ignore mouse cursor commands" is now two settings in
  File > Settings > Input: "Always show the mouse cursor", also in the Run
  menu, and "Ignore mouse moves by programs". With the first one on, the right
  stick moves the pointer in any program. A settings file with the old setting
  on reads as both on.
- The emulator takes less memory at start-up.
- Text shown by the emulator uses SmileBASIC 4's terms.

### Fixed

- `SPANIM` and the other animation commands read a target by its first
  letters, like SmileBASIC 4. A target such as `"C,"` no longer stops with
  Animation type mismatch.
- `TANIM` with a UV or I target returns before it reads the keys, like
  SmileBASIC 4.
- `LOADG "PNG:NAME"` works in SmileBASIC 4's own projects, so
  `#TOOL/ICONED.PRG` shows its sample icons.
- Typing in the file picker's list of projects chooses the first match, not
  the second.

## 0.1.0 beta 1 (2026-11-21)

The first public build: SmileBASIC 4 programs on Windows, macOS, Linux and
Linux handhelds, with the editor, the debugger and the project manager.
