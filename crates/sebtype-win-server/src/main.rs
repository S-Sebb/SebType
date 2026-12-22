#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    std::process::exit(sebtype_win_server::server::main_entry());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("sebtype-server is only supported on Windows");
    std::process::exit(1);
}
