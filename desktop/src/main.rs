//! SaveHarbour desktop app: window and tray around `saveharbour-core`.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod commands;
mod service;
mod settings;
mod shell;
mod tray;
mod view;
mod world;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some(world::DISCOVER) {
        return world::discover_child(args.iter().any(|a| a == world::REFRESH));
    }
    match shell::run(args.iter().any(|a| a == shell::HIDDEN)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
