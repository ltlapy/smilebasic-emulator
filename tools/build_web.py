#!/usr/bin/env python3
"""Builds smilebasic for browsers, as WebAssembly, into target/web.

This uses emcc from your PATH, or from the emsdk folder that --emsdk or the EMSDK
variable names. It downloads nothing: when something is missing, it prints what to
install and stops.

See docs/building/building-web.md.
"""

import argparse
import functools
import http.server
import os
import shutil
import socket
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
TARGET = "wasm32-unknown-emscripten"
OUT = REPO / "target" / "web"
PAGE = ("index.html", "files.js", "pad.js", "page.js")
BUILT = ("smilebasic.js", "smilebasic.wasm")
# The browser build leaves the SoundFont out of the program; the page fetches it.
SOUNDS = REPO / "crates" / "sb-sdl" / "sounds"
SOUND_FILES = ("GeneralUser-GS.sf2", "GeneralUser-GS-LICENSE.txt")
# Every copy given out carries the licenses of the crates, SDL, fonts and SoundFont in it.
NOTICES = "THIRD-PARTY-NOTICES.txt"

LINK_ARGS = (
    # What the emulator holds once DIRECT mode shows (92 MiB), so that it starts without
    # growing. Each graphic page a program draws on adds 16.5 MiB.
    "-sINITIAL_MEMORY=96MB",
    "-sALLOW_MEMORY_GROWTH=1",
    # A phone's browser closes a page that takes much more.
    "-sMAXIMUM_MEMORY=1GB",
    # The parser needs the 1 MiB that Windows gives a main thread; Emscripten gives 64 KiB.
    "-sSTACK_SIZE=1MB",
    "-sMAX_WEBGL_VERSION=2",
    # The window's loop never returns. Asyncify lets it give the browser its turn at each
    # present and each wait.
    "-sASYNCIFY=1",
    "-sASYNCIFY_STACK_SIZE=1048576",
    # SDL's software renderer calls into Browser without asking for it.
    "-sDEFAULT_LIBRARY_FUNCS_TO_INCLUDE=$Browser",
    # web/files.js keeps the data folder in IndexedDB.
    "-lidbfs.js",
    # HEAPU8 is there to measure the memory: Module.HEAPU8.length.
    "-sEXPORTED_RUNTIME_METHODS=FS,IDBFS,ENV,HEAPU8,addRunDependency,removeRunDependency,ccall",
    # What web/page.js calls: crates/sb-sdl/src/web.rs.
    "-sEXPORTED_FUNCTIONS=_main,_sb_web_picked,_sb_web_canceled,_sb_web_settings,_sb_web_package",
)


def stop(message: str) -> None:
    sys.exit(f"build_web: {message}")


def environment(emsdk: str | None) -> dict[str, str]:
    """The build's environment: the caller's, with emsdk's emcc on PATH when one is named."""
    env = dict(os.environ)
    if emsdk and not shutil.which("emcc"):
        root = Path(emsdk).expanduser()
        emcc_dir = root / "upstream" / "emscripten"
        if not (emcc_dir / "emcc").exists():
            stop(f"no emcc under {root}; run `./emsdk install latest` there")
        env["PATH"] = os.pathsep.join((str(emcc_dir), str(root), env.get("PATH", "")))
        env.setdefault("EM_CONFIG", str(root / ".emscripten"))
    if not shutil.which("emcc", path=env.get("PATH")):
        stop(
            "emcc is not on PATH. Install emsdk "
            "(https://emscripten.org/docs/getting_started/downloads.html), then run "
            "`source emsdk_env.sh`, or name its folder with --emsdk."
        )
    installed = subprocess.run(
        ["rustup", "target", "list", "--installed"], capture_output=True, text=True, check=False
    )
    if installed.returncode == 0 and TARGET not in installed.stdout.split():
        stop(f"the Rust target is missing; run `rustup target add {TARGET}`")
    flags = " ".join(f"-C link-arg={arg}" for arg in LINK_ARGS)
    env["CARGO_TARGET_WASM32_UNKNOWN_EMSCRIPTEN_RUSTFLAGS"] = flags
    return env


def build(env: dict[str, str]) -> None:
    command = ["cargo", "build", "--release", "--target", TARGET, "-p", "sb-sdl"]
    if subprocess.run(command, cwd=REPO, env=env, check=False).returncode != 0:
        stop("cargo build failed")
    OUT.mkdir(parents=True, exist_ok=True)
    built = REPO / "target" / TARGET / "release"
    for name in PAGE:
        shutil.copy2(REPO / "web" / name, OUT / name)
    for name in BUILT:
        shutil.copy2(built / name, OUT / name)
    for name in SOUND_FILES:
        shutil.copy2(SOUNDS / name, OUT / name)
    shutil.copy2(REPO / NOTICES, OUT / NOTICES)
    print(f"build_web: wrote {OUT.relative_to(REPO)}", flush=True)


def lan_address() -> str | None:
    """This computer's address on its network, as other devices reach it."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        try:
            # Sends nothing: connecting a datagram socket only chooses the route.
            probe.connect(("192.0.2.1", 9))
        except OSError:
            return None
        return probe.getsockname()[0]


def serve(host: str, port: int) -> None:
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(OUT))
    with http.server.ThreadingHTTPServer((host, port), handler) as server:
        shown = host
        if host in ("0.0.0.0", ""):
            shown = lan_address() or "this computer's address"
            print("build_web: anyone on your network can open this page while it is served")
        print(f"build_web: open http://{shown}:{port}/ (Ctrl+C stops)", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--emsdk", default=os.environ.get("EMSDK"), help="the emsdk folder")
    parser.add_argument("--serve", action="store_true", help="serve target/web on this computer")
    parser.add_argument("--port", type=int, default=8766, help="the port for --serve")
    parser.add_argument(
        "--host",
        default="127.0.0.1",
        help="the address --serve listens on; 0.0.0.0 lets a phone on your network open the page",
    )
    args = parser.parse_args()
    build(environment(args.emsdk))
    if args.serve:
        serve(args.host, args.port)


if __name__ == "__main__":
    main()
