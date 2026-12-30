mod cli;
mod commands;
mod log;
mod process;
mod runner;
mod state;

use std::ffi::OsString;
use std::process::ExitCode;

use cli::Mode;
use state::Store;

fn main() -> ExitCode {
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    if raw.first().and_then(|arg| arg.to_str()) == Some("--__internal-run") {
        return runner::run(&raw[1..]);
    }

    let cli = match cli::parse(raw) {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return ExitCode::from(err.exit_code() as u8);
        }
    };

    let store = match Store::from_env() {
        Ok(store) => store,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("jb: {e}");
            }
            return ExitCode::FAILURE;
        }
    };

    match dispatch(&store, cli.mode) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("jb: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

fn dispatch(store: &Store, mode: Mode) -> Result<(), String> {
    match mode {
        Mode::List => commands::list(store),
        Mode::Names => commands::print_names(store),
        Mode::Log { name, lines } => commands::show_log(store, &name, &lines),
        Mode::Follow { name } => commands::follow_log(store, &name),
        Mode::Clean => {
            let _lock = store.lock()?;
            commands::clean(store)
        }
        Mode::Stop { name } => {
            let _lock = store.lock()?;
            commands::stop(store, &name)
        }
        Mode::Kill { name } => {
            let _lock = store.lock()?;
            commands::kill(store, &name)
        }
        Mode::Drop { name } => {
            let _lock = store.lock()?;
            commands::drop_job(store, &name)
        }
        Mode::Restart(name) => {
            let _lock = store.lock()?;
            match name {
                Some(name) => commands::restart(store, &name),
                None => commands::restart_all(store, false),
            }
        }
        Mode::RestartAll => {
            let _lock = store.lock()?;
            commands::restart_all(store, true)
        }
        Mode::Start { name, cmd, temp } => {
            let _lock = store.lock()?;
            commands::start(store, &name, temp, &cmd)
        }
    }
}
