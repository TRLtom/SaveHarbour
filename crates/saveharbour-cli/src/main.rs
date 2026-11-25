//! `saveharbour` command line interface. Thin: all logic is in `saveharbour-core`.

mod app;
mod args;
mod backend;
mod commands;
mod conflict;
#[cfg(debug_assertions)]
mod debug;
mod devices;
mod doctor;
mod remote;
mod sync;
mod watch;

use clap::Parser;
use saveharbour_core::Error;
use serde_json::json;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args = args::Cli::parse();
    let json = args.json;
    let watching = matches!(args.command, args::Command::Watch { .. });
    match commands::run(args) {
        Ok(out) => {
            if out.json.is_null() {
                // `watch` has already printed everything.
            } else if json {
                println!("{}", out.json);
            } else if !out.text.is_empty() {
                println!("{}", out.text);
            }
            ExitCode::from(out.code)
        }
        Err(e) => {
            let code = exit_code(&e);
            if json && watching {
                println!("{}", watch::fatal(&e, code));
            } else if json {
                println!("{}", json!({ "error": { "code": code, "message": format!("{e:#}") } }));
            }
            eprintln!("error: {e:#}");
            ExitCode::from(code)
        }
    }
}

/// SCOPE §13 exit codes; 1 is everything without a code of its own.
fn exit_code(e: &anyhow::Error) -> u8 {
    e.downcast_ref::<Error>().map_or(1, core_code)
}

pub(crate) fn core_code(e: &Error) -> u8 {
    match e {
        Error::Invalid(_) | Error::NotFound(_) => 2,
        Error::GameRunning { .. } => 10,
        Error::Integrity(_) => 30,
        Error::DiskSpace { .. } => 40,
        Error::Io { source, .. } if source.kind() == std::io::ErrorKind::StorageFull => 40,
        Error::Backend { .. } | Error::BackendUnavailable(_) => 20,
        Error::CredentialsRejected(_) | Error::CredentialsMissing(_) => 21,
        Error::QuotaExceeded(_) => 40,
        Error::RecoveryPending { cause, .. } => core_code(cause),
        _ => 1,
    }
}
