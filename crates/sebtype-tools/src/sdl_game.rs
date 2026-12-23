//! A game's window for `test-game-keys.sh` (#665): SDL2 with text input on, and no text field.
//!
//! Dynamically loads `libSDL2-2.0.so.0`.

#[cfg(unix)]
mod imp {
    use std::ffi::{CStr, CString};
    use std::io::{self, Write};
    use std::os::raw::{c_char, c_int, c_uint, c_void};
    use std::thread;
    use std::time::{Duration, Instant};

    const SDL_INIT_VIDEO: c_uint = 0x20;
    const SDL_WINDOW_SHOWN: c_uint = 0x4;
    const SDL_WINDOWEVENT: u32 = 0x200;
    const SDL_TEXTEDITING: u32 = 0x302;
    const SDL_TEXTINPUT: u32 = 0x303;
    const SDL_WINDOWEVENT_FOCUS_GAINED: u8 = 12;

    fn extract_text(event: &[u8; 56], at: usize) -> String {
        let slice = &event[at..at + 32];
        let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
        String::from_utf8_lossy(&slice[..end]).into_owned()
    }

    fn stdin_eof() -> bool {
        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let r = unsafe { libc::poll(&mut pfd, 1, 0) };
        if r <= 0 {
            return false;
        }
        if (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            let mut buf = [0u8; 256];
            let n = unsafe {
                libc::read(
                    libc::STDIN_FILENO,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len(),
                )
            };
            return n <= 0;
        }
        false
    }

    unsafe fn dlsym_fn<T>(handle: *mut c_void, name: &str) -> Result<T, String> {
        let cname = CString::new(name).unwrap();
        let ptr = libc::dlsym(handle, cname.as_ptr());
        if ptr.is_null() {
            return Err(format!("missing symbol '{name}' in libSDL2-2.0.so.0"));
        }
        Ok(std::mem::transmute_copy(&ptr))
    }

    pub fn run(args: &[String]) -> i32 {
        if args.len() != 1 {
            eprintln!("Usage: sebtype-tools sdl-game <seconds>");
            return 2;
        }
        let Ok(seconds) = args[0].parse::<f64>() else {
            eprintln!("sdl-game: invalid seconds '{}'", args[0]);
            return 2;
        };

        let libname = CString::new("libSDL2-2.0.so.0").unwrap();
        let handle = unsafe { libc::dlopen(libname.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            let msg = unsafe {
                let p = libc::dlerror();
                if p.is_null() {
                    "unknown error".to_string()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            eprintln!("sdl-game: failed to load libSDL2-2.0.so.0: {msg}");
            return 1;
        }

        let res = (|| -> Result<(), String> {
            unsafe {
                let sdl_init: unsafe extern "C" fn(c_uint) -> c_int = dlsym_fn(handle, "SDL_Init")?;
                let sdl_create_window: unsafe extern "C" fn(
                    *const c_char,
                    c_int,
                    c_int,
                    c_int,
                    c_int,
                    c_uint,
                ) -> *mut c_void = dlsym_fn(handle, "SDL_CreateWindow")?;
                let sdl_get_error: unsafe extern "C" fn() -> *const c_char =
                    dlsym_fn(handle, "SDL_GetError")?;
                let sdl_start_text_input: unsafe extern "C" fn() =
                    dlsym_fn(handle, "SDL_StartTextInput")?;
                let sdl_poll_event: unsafe extern "C" fn(*mut u8) -> c_int =
                    dlsym_fn(handle, "SDL_PollEvent")?;
                let sdl_quit: unsafe extern "C" fn() = dlsym_fn(handle, "SDL_Quit")?;

                if sdl_init(SDL_INIT_VIDEO) != 0 {
                    let err = CStr::from_ptr(sdl_get_error()).to_string_lossy();
                    return Err(format!("SDL_Init: {err}"));
                }
                let title = CString::new("SebType game").unwrap();
                let window =
                    sdl_create_window(title.as_ptr(), 100, 100, 320, 240, SDL_WINDOW_SHOWN);
                if window.is_null() {
                    let err = CStr::from_ptr(sdl_get_error()).to_string_lossy();
                    sdl_quit();
                    return Err(format!("SDL_CreateWindow: {err}"));
                }
                sdl_start_text_input();

                let mut event = [0u8; 56];
                let end = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
                let mut stdout = io::stdout();
                while Instant::now() < end && !stdin_eof() {
                    while sdl_poll_event(event.as_mut_ptr()) != 0 {
                        let kind = u32::from_le_bytes([event[0], event[1], event[2], event[3]]);
                        if kind == SDL_WINDOWEVENT && event[12] == SDL_WINDOWEVENT_FOCUS_GAINED {
                            let _ = writeln!(stdout, "ready");
                            let _ = stdout.flush();
                        } else if kind == SDL_TEXTINPUT {
                            let _ = writeln!(stdout, "text {}", extract_text(&event, 12));
                            let _ = stdout.flush();
                        } else if kind == SDL_TEXTEDITING {
                            let t = extract_text(&event, 12);
                            if !t.is_empty() {
                                let _ = writeln!(stdout, "editing {t}");
                                let _ = stdout.flush();
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                sdl_quit();
                Ok(())
            }
        })();

        unsafe {
            libc::dlclose(handle);
        }
        match res {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        }
    }
}

#[cfg(not(unix))]
mod imp {
    pub fn run(_args: &[String]) -> i32 {
        eprintln!("sdl-game: requires Linux/SDL2");
        1
    }
}

pub fn run(args: &[String]) -> i32 {
    imp::run(args)
}
