#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod domain;
mod platform;
mod services;
mod storage;
mod ui;

fn main() {
    #[cfg(windows)]
    {
        let args: Vec<_> = std::env::args().skip(1).collect();
        if args
            .first()
            .is_some_and(|s| s == "--release-port" || s == "--stop-process")
        {
            if platform::windows::run_port_helper(&args).is_err() {
                std::process::exit(1);
            }
            return;
        }
    }
    #[cfg(windows)]
    if let Err(error) = platform::windows::run() {
        eprintln!("{error}");
    }
    #[cfg(not(windows))]
    eprintln!("The UI preview currently supports Windows only.");
}
