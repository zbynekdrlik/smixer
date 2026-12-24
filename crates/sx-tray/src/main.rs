//! `smixer-tray`: the icon in the taskbar beside the programs. It shows how
//! smixer is, opens its page and copies its address. Exit ends the icon only.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod windows_tray;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows_tray::main()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("smixer-tray runs on Windows only");
    std::process::ExitCode::FAILURE
}
