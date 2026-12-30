mod cli;
mod commands;
mod log;
mod process;
mod runner;
mod state;

use std::ffi::OsString;
use std::process::ExitCode;

use cli::Command;
use state::Store;

fn main() -> ExitCode {
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    let command = match cli::parse(raw) {
        Ok(command) => command,
        Err(err) => {
            let _ = err.print();
            return ExitCode::from(err.exit_code() as u8);
        }
    };

    if let Command::InternalRun {
        pid_file,
        log_file,
        log_max,
        command,
    } = command
    {
        return runner::run(&pid_file, &log_file, log_max, &command).unwrap_or(ExitCode::FAILURE);
    }

    let store = match Store::from_env() {
        Ok(store) => store,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("jb: {e}");
            }
            return ExitCode::FAILURE;
        }
    };

    match dispatch(&store, command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("jb: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

fn dispatch(store: &Store, command: Command) -> Result<(), String> {
    match command {
        Command::List { names: true } => commands::print_names(store),
        Command::List { names: false } => commands::list(store),
        Command::Start {
            temp,
            name,
            command,
        } => {
            let _lock = store.lock()?;
            commands::start(store, &name, temp, &command)
        }
        Command::Stop { all: true, .. } => {
            let _lock = store.lock()?;
            let names = commands::all_names(store)?;
            each(&names, |name| commands::stop(store, name))
        }
        Command::Stop { all: false, names } => {
            let _lock = store.lock()?;
            each(&names, |name| commands::stop(store, name))
        }
        Command::Kill { all: true, .. } => {
            let _lock = store.lock()?;
            let names = commands::all_names(store)?;
            each(&names, |name| commands::kill(store, name))
        }
        Command::Kill { all: false, names } => {
            let _lock = store.lock()?;
            each(&names, |name| commands::kill(store, name))
        }
        Command::Restart { all: true, .. } => {
            let _lock = store.lock()?;
            commands::restart_all(store)
        }
        Command::Restart { all: false, names } => {
            let _lock = store.lock()?;
            each(&names, |name| commands::restart(store, name))
        }
        Command::Rm { all: true, .. } => {
            let _lock = store.lock()?;
            let names = commands::all_names(store)?;
            each(&names, |name| commands::remove(store, name))
        }
        Command::Rm { all: false, names } => {
            let _lock = store.lock()?;
            each(&names, |name| commands::remove(store, name))
        }
        Command::Clean => {
            let _lock = store.lock()?;
            commands::clean(store)
        }
        Command::Log {
            follow,
            lines,
            name,
        } => {
            if follow {
                commands::follow_log(store, &name, lines)
            } else {
                commands::show_log(store, &name, lines)
            }
        }
        Command::InternalRun { .. } => unreachable!("内部模式已在 main 中提前处理"),
    }
}

/// 依次执行多个任务的操作；单个失败不打断后续，最后统一返回失败。
fn each(names: &[String], mut op: impl FnMut(&str) -> Result<(), String>) -> Result<(), String> {
    let mut failed = false;
    for name in names {
        if let Err(e) = op(name) {
            if !e.is_empty() {
                eprintln!("jb: {e}");
            }
            failed = true;
        }
    }
    if failed { Err(String::new()) } else { Ok(()) }
}
