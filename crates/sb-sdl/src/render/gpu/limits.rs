//! What a renderer can hold: the size of a texture, and the memory of a
//! GLES2 driver.

use std::ptr::null;

use sdl3::sys::render::{SDL_GetRendererName, SDL_Renderer};
use sdl3::sys::video::SDL_GL_GetProcAddress;

use super::text_of;

/// Whether SDL can safely be asked for a texture of this size on `renderer`, with an
/// error message if not. SDL 3.4.18 frees its data twice in `GLES2_CreateTexture` on
/// GL_OUT_OF_MEMORY and aborts, with no chance to save anything, so GL is asked first.
pub fn texture_fits(renderer: *mut SDL_Renderer, w: u32, h: u32) -> Result<(), String> {
    match !renderer_is_gles2(renderer) || gles2_can_hold(w as i32, h as i32) {
        true => Ok(()),
        false => Err(format!("a texture of {w}x{h} was refused")),
    }
}

/// Asks GL whether it can hold a texture, on an OpenGL ES renderer.
pub(super) fn gles2_can_hold(w: i32, h: i32) -> bool {
    const GL_TEXTURE_2D: u32 = 0x0DE1;
    const GL_TEXTURE_BINDING_2D: u32 = 0x8069;
    const GL_RGBA: u32 = 0x1908;
    const GL_UNSIGNED_BYTE: u32 = 0x1401;
    let _ = gl_out_of_memory();
    type TexImage = extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const u8);
    // SAFETY: as in device_name, on this thread and only on a GL driver. SDL
    // remembers which texture is bound, so the old binding is restored.
    unsafe {
        let get = |name: &std::ffi::CStr| SDL_GL_GetProcAddress(name.as_ptr());
        let (Some(get_int), Some(generate), Some(bind), Some(image), Some(delete)) = (
            get(c"glGetIntegerv"),
            get(c"glGenTextures"),
            get(c"glBindTexture"),
            get(c"glTexImage2D"),
            get(c"glDeleteTextures"),
        ) else {
            return true;
        };
        let get_int: extern "C" fn(u32, *mut i32) = std::mem::transmute(get_int);
        let generate: extern "C" fn(i32, *mut u32) = std::mem::transmute(generate);
        let bind: extern "C" fn(u32, u32) = std::mem::transmute(bind);
        let image: TexImage = std::mem::transmute(image);
        let delete: extern "C" fn(i32, *const u32) = std::mem::transmute(delete);
        let (mut bound, mut probe) = (0, 0);
        get_int(GL_TEXTURE_BINDING_2D, &mut bound);
        generate(1, &mut probe);
        bind(GL_TEXTURE_2D, probe);
        image(
            GL_TEXTURE_2D,
            0,
            GL_RGBA as i32,
            w,
            h,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            null(),
        );
        let fits = !gl_out_of_memory();
        bind(GL_TEXTURE_2D, bound as u32);
        delete(1, &probe);
        fits
    }
}

/// Clears GL's errors, and returns whether one of them was out of memory.
pub(super) fn gl_out_of_memory() -> bool {
    const GL_NO_ERROR: u32 = 0;
    const GL_OUT_OF_MEMORY: u32 = 0x0505;
    // SAFETY: as in device_name, on this thread and only on a GL driver.
    unsafe {
        let Some(get) = SDL_GL_GetProcAddress(c"glGetError".as_ptr()) else {
            return false;
        };
        let get: extern "C" fn() -> u32 = std::mem::transmute(get);
        let mut out = false;
        // A lost context keeps giving errors. Only a few can occur here.
        for _ in 0..8 {
            match get() {
                GL_NO_ERROR => break,
                error => out |= error == GL_OUT_OF_MEMORY,
            }
        }
        out
    }
}

pub(super) fn renderer_is_gles2(renderer: *mut SDL_Renderer) -> bool {
    // SAFETY: the renderer is valid, and the name string belongs to SDL.
    unsafe { text_of(SDL_GetRendererName(renderer)) == "opengles2" }
}

/// Whether a renderer's driver is OpenGL or OpenGL ES.
pub(super) fn renderer_on_gl(renderer: *mut SDL_Renderer) -> bool {
    // SAFETY: the renderer is valid, and the name string belongs to SDL.
    let name = unsafe { text_of(SDL_GetRendererName(renderer)) };
    name.starts_with("opengl")
}
