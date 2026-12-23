//! SebType standalone Linux input method daemon (`/usr/bin/sebtype-im`).
#[cfg(has_system_libs)]
use std::env;
#[cfg(has_system_libs)]
use std::ffi::{c_int, c_void};
#[cfg(has_system_libs)]
use std::process::ExitCode;
#[cfg(has_system_libs)]
use std::ptr;
#[cfg(has_system_libs)]
use std::rc::Rc;

#[cfg(has_system_libs)]
use sebtype_linux_im::app::{AppOptions, SebTypeApp};
#[cfg(has_system_libs)]
use sebtype_linux_im::control_service::ControlService;
#[cfg(has_system_libs)]
use sebtype_linux_im::ffi::libc_sys;
#[cfg(has_system_libs)]
use sebtype_linux_im::ffi::systemd::{
    self, sd_bus, sd_bus_attach_event, sd_bus_flush_close_unref, sd_bus_open_user, sd_bus_unref,
    sd_event, sd_event_add_signal, sd_event_default, sd_event_exit, sd_event_loop, sd_event_source,
    sd_event_source_unref, sd_event_unref, signalfd_siginfo,
};
#[cfg(has_system_libs)]
use sebtype_linux_im::ibus_portal::IbusPortal;
#[cfg(has_system_libs)]
use sebtype_linux_im::tray_service::TrayService;
#[cfg(has_system_libs)]
use sebtype_linux_im::ui::popup_controller::PopupController;
#[cfg(has_system_libs)]
use sebtype_linux_im::wayland_im::WaylandIm;
#[cfg(has_system_libs)]
use sebtype_linux_im::xim_server::XimServer;

#[cfg(has_system_libs)]
const SEBTYPE_VERSION: &str = env!("SEBTYPE_VERSION");

#[cfg(has_system_libs)]
unsafe extern "C" fn on_signal(
    _src: *mut sd_event_source,
    _si: *const signalfd_siginfo,
    userdata: *mut c_void,
) -> c_int {
    let app = &*(userdata as *const SebTypeApp);
    app.shutdown();
    let ev = app.event_loop();
    if !ev.is_null() {
        sd_event_exit(ev, 0);
    }
    0
}

#[cfg(has_system_libs)]
fn print_usage(argv0: &str) {
    eprint!(
        "Usage: {argv0} [OPTIONS]\n\
         \x20 --headless          Run without Wayland/X11 display (D-Bus, IBus portal, tray)\n\
         \x20 --config-dir PATH   Override configuration directory (sebtype.conf)\n\
         \x20 --data-dir PATH     Override user data / asset directory\n\
         \x20 --version           Print version and exit\n\
         \x20 -h, --help          Show this help\n"
    );
}

#[cfg(has_system_libs)]
fn main() -> ExitCode {
    let mut opts = AppOptions {
        version: SEBTYPE_VERSION.to_string(),
        kwin_managed: env::var("WAYLAND_SOCKET")
            .map(|v| !v.is_empty())
            .unwrap_or(false),
        ..AppOptions::default()
    };

    let args: Vec<String> = env::args().collect();
    let argv0 = args.first().map(|s| s.as_str()).unwrap_or("sebtype-im");
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--headless" {
            opts.headless = true;
        } else if arg == "--version" {
            println!("sebtype-im {SEBTYPE_VERSION}");
            return ExitCode::SUCCESS;
        } else if arg == "-h" || arg == "--help" {
            print_usage(argv0);
            return ExitCode::SUCCESS;
        } else if arg == "--config-dir" {
            if i + 1 >= args.len() {
                eprintln!("sebtype-im: --config-dir requires a path");
                return ExitCode::from(2);
            }
            i += 1;
            opts.config_dir = args[i].clone();
        } else if let Some(rest) = arg.strip_prefix("--config-dir=") {
            opts.config_dir = rest.to_string();
        } else if arg == "--data-dir" {
            if i + 1 >= args.len() {
                eprintln!("sebtype-im: --data-dir requires a path");
                return ExitCode::from(2);
            }
            i += 1;
            opts.data_dir = args[i].clone();
        } else if let Some(rest) = arg.strip_prefix("--data-dir=") {
            opts.data_dir = rest.to_string();
        } else {
            eprintln!("sebtype-im: unknown option '{arg}'");
            print_usage(argv0);
            return ExitCode::from(2);
        }
        i += 1;
    }

    // Block SIGTERM and SIGINT before creating sd-event signal handlers so shutdown runs cleanly on the loop.
    // SAFETY: `mask` is initialized on the stack and passed to POSIX `sigprocmask`.
    unsafe {
        let mut mask = libc_sys::sigset_t { val: [0; 16] };
        libc_sys::sigemptyset(&mut mask);
        libc_sys::sigaddset(&mut mask, libc_sys::SIGTERM);
        libc_sys::sigaddset(&mut mask, libc_sys::SIGINT);
        libc_sys::sigprocmask(libc_sys::SIG_BLOCK, &mask, ptr::null_mut());
    }

    let mut event: *mut sd_event = ptr::null_mut();
    // SAFETY: `event` is a valid out-pointer for `sd_event_default`.
    let r = unsafe { sd_event_default(&mut event) };
    if r < 0 {
        eprintln!(
            "sebtype-im: sd_event_default failed: {}",
            libc_sys::strerror_string(-r)
        );
        return ExitCode::from(1);
    }

    let mut bus: *mut sd_bus = ptr::null_mut();
    // SAFETY: `bus` is a valid out-pointer for `sd_bus_open_user`.
    let r = unsafe { sd_bus_open_user(&mut bus) };
    if r < 0 {
        eprintln!(
            "sebtype-im: sd_bus_open_user failed: {}",
            libc_sys::strerror_string(-r)
        );
        // SAFETY: `event` was initialized by `sd_event_default`.
        unsafe {
            sd_event_unref(event);
        }
        return ExitCode::from(1);
    }

    // SAFETY: Both `bus` and `event` are valid live libsystemd handles.
    let r = unsafe { sd_bus_attach_event(bus, event, 0) };
    if r < 0 {
        eprintln!(
            "sebtype-im: sd_bus_attach_event failed: {}",
            libc_sys::strerror_string(-r)
        );
        // SAFETY: Cleaning up owned `bus` and `event` handles on attach failure.
        unsafe {
            sd_bus_unref(bus);
            sd_event_unref(event);
        }
        return ExitCode::from(1);
    }

    let app = SebTypeApp::new(event, opts);

    let mut sigterm_src: *mut sd_event_source = ptr::null_mut();
    let mut sigint_src: *mut sd_event_source = ptr::null_mut();
    // SAFETY: `event` is live and `sigterm_src`/`sigint_src` are unreffed before `app` drops.
    unsafe {
        sd_event_add_signal(
            event,
            &mut sigterm_src,
            libc_sys::SIGTERM,
            Some(on_signal),
            Rc::as_ptr(&app) as *mut c_void,
        );
        sd_event_add_signal(
            event,
            &mut sigint_src,
            libc_sys::SIGINT,
            Some(on_signal),
            Rc::as_ptr(&app) as *mut c_void,
        );
    }

    let control = ControlService::new(Rc::clone(&app), bus);
    if !control.start() {
        eprintln!("sebtype-im: failed to export dev.sebb.SebType control service");
        // SAFETY: Unreffing all owned libsystemd handles before early exit.
        unsafe {
            if !sigterm_src.is_null() {
                sd_event_source_unref(sigterm_src);
            }
            if !sigint_src.is_null() {
                sd_event_source_unref(sigint_src);
            }
            sd_bus_flush_close_unref(bus);
            sd_event_unref(event);
        }
        return ExitCode::from(1);
    }

    let popup = PopupController::new(Some(Rc::clone(&app)), event, bus);
    app.set_popup_controller(Some(Rc::clone(&popup)));
    popup.start();

    let tray = TrayService::new(Rc::clone(&app), bus, event);
    tray.start();

    let ibus = IbusPortal::new(Rc::clone(&app), bus, event);
    ibus.start();

    let wayland = WaylandIm::new(Rc::clone(&app), event, Some(Rc::clone(&popup)));
    wayland.start();

    let xim = XimServer::new(Rc::clone(&app), event, Some(Rc::clone(&popup)));
    xim.start();

    // SAFETY: `event` is a valid configured `sd_event*` loop.
    let loop_res = unsafe { sd_event_loop(event) };
    if loop_res < 0 {
        eprintln!(
            "sebtype-im: sd_event_loop exited with error: {}",
            libc_sys::strerror_string(-loop_res)
        );
    }

    app.shutdown();
    xim.stop();
    wayland.stop();
    ibus.stop();
    popup.stop();
    tray.stop();
    control.stop();

    // Break Rc cycles before closing sd-bus / sd-event.
    app.set_popup_controller(None);

    // SAFETY: All frontends are stopped and `app` is still alive; release owned libsystemd handles.
    unsafe {
        systemd::unref_event_source(&mut sigterm_src);
        systemd::unref_event_source(&mut sigint_src);
        sd_bus_flush_close_unref(bus);
        sd_event_unref(event);
    }

    if loop_res < 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(not(has_system_libs))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "sebtype-im binary requires Linux system libraries (libsystemd, libpng, wayland-client, xkbcommon, xcb, xcb-randr, cairo, pango, pangocairo)"
    );
    std::process::ExitCode::from(1)
}
