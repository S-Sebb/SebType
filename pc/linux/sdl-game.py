#!/usr/bin/env python3
"""A game's window for test-setup-ime.sh's per-app-language check (#665): SDL2 with text input on, as SDL2 starts it
on a desktop, and no text field. It prints each key's text as SDL gives it, one line each: "text w" when the input
method let the key through, "editing w" when it took it into a preedit. "ready" once its window has the keyboard
focus; it stops after `seconds` or on stdin's end. SebType's own, MIT."""

import ctypes
import select
import sys
import time

SDL_INIT_VIDEO, SDL_WINDOW_SHOWN = 0x20, 0x4
SDL_WINDOWEVENT, SDL_TEXTEDITING, SDL_TEXTINPUT = 0x200, 0x302, 0x303
SDL_WINDOWEVENT_FOCUS_GAINED = 12

sdl = ctypes.CDLL("libSDL2-2.0.so.0")
sdl.SDL_CreateWindow.restype = ctypes.c_void_p
sdl.SDL_CreateWindow.argtypes = [ctypes.c_char_p] + [ctypes.c_int] * 5
sdl.SDL_GetError.restype = ctypes.c_char_p
event = (ctypes.c_uint8 * 56)()


def text(at):
    return bytes(event[at : at + 32]).split(b"\0")[0].decode()


if sdl.SDL_Init(SDL_INIT_VIDEO):
    sys.exit(f"SDL_Init: {sdl.SDL_GetError().decode()}")
window = sdl.SDL_CreateWindow(b"SebType game", 100, 100, 320, 240, SDL_WINDOW_SHOWN)
if not window:
    sys.exit(f"SDL_CreateWindow: {sdl.SDL_GetError().decode()}")
sdl.SDL_StartTextInput()
end = time.time() + float(sys.argv[1])
while time.time() < end and not (
    select.select([sys.stdin], [], [], 0)[0] and not sys.stdin.readline()
):
    while sdl.SDL_PollEvent(event):
        kind = int.from_bytes(bytes(event[:4]), "little")
        if kind == SDL_WINDOWEVENT and event[12] == SDL_WINDOWEVENT_FOCUS_GAINED:
            print("ready", flush=True)
        elif kind == SDL_TEXTINPUT:
            print("text", text(12), flush=True)
        elif kind == SDL_TEXTEDITING and text(12):
            print("editing", text(12), flush=True)
    time.sleep(0.01)
