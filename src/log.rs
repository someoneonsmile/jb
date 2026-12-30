//! 任务日志：环形日志初始化、读取与跟随。

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use ringlog::engine::{Reader, Ring, StartPos, locate_start};

use crate::state::Store;

pub fn env_max() -> u64 {
    match std::env::var("JB_LOG_MAX") {
        Ok(v) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => {
            v.parse::<u64>().unwrap_or(65536)
        }
        _ => 65536,
    }
}

fn lock_path_for(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

fn remove_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("无法删除 {}: {e}", path.display())),
    }
}

pub fn is_ringlog(path: &Path) -> bool {
    Reader::open(path).is_ok()
}

pub fn prepare(log: &Path, max: u64) -> Result<(), String> {
    if max > 0 {
        let keep = match fs::metadata(log) {
            Ok(meta) if meta.is_file() && meta.len() == max => Reader::open(log).is_ok(),
            _ => false,
        };
        if !keep {
            remove_if_exists(log)?;
            let ring = Ring::open(log, max, false)
                .map_err(|e| format!("初始化环形日志失败（JB_LOG_MAX={max}）: {e}"))?;
            drop(ring);
        }
    } else {
        if is_ringlog(log) {
            let _ = fs::remove_file(log);
        }
        remove_if_exists(&lock_path_for(log))?;
        if log.is_dir() {
            return Err(format!("{} 是目录，无法作为日志文件", log.display()));
        }
        if !log.exists() {
            File::create(log).map_err(|e| format!("无法创建日志 {}: {e}", log.display()))?;
        }
    }
    Ok(())
}

pub fn show(store: &Store, name: &str, lines: &str, out: &mut dyn Write) -> Result<(), String> {
    let log = store.log_path(name);
    let lines = match lines.parse::<u64>() {
        Ok(n) if lines.bytes().all(|b| b.is_ascii_digit()) => n,
        _ => 50,
    };
    if !log.is_file() {
        return Err(format!("没有名为 '{name}' 的日志"));
    }
    if lines == 0 {
        return Ok(());
    }
    if is_ringlog(&log) {
        show_ring(&log, lines, out)
    } else {
        tail_to(&log, lines, out)
    }
}

fn show_ring(log: &Path, lines: u64, out: &mut dyn Write) -> Result<(), String> {
    let reader = Reader::open(log).map_err(|e| format!("{e}"))?;
    reader
        .with_snapshot(|r, h| {
            let located = locate_start(r, h, StartPos::Last(lines))?;
            let end = h.total_written;
            let mut pos = located.pos;
            let mut buf = vec![0u8; 64 * 1024];
            while pos < end {
                let n = ((end - pos) as usize).min(buf.len());
                r.read_exact_abs(pos, &mut buf[..n])?;
                out.write_all(&buf[..n])?;
                pos += n as u64;
            }
            Ok(())
        })
        .map_err(|e| format!("{e}"))
}

fn tail_to(log: &Path, lines: u64, out: &mut dyn Write) -> Result<(), String> {
    let mut child = Command::new("tail")
        .arg("-n")
        .arg(lines.to_string())
        .arg(log)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法运行 tail: {e}"))?;
    if let Some(mut stdout) = child.stdout.take() {
        io::copy(&mut stdout, out).map_err(|e| format!("{e}"))?;
    }
    let _ = child.wait();
    Ok(())
}

pub fn follow(store: &Store, name: &str) -> Result<(), String> {
    let log = store.log_path(name);
    if !log.is_file() {
        return Err(format!("没有名为 '{name}' 的日志"));
    }
    if is_ringlog(&log) {
        let reader = Reader::open(&log).map_err(|e| format!("{e}"))?;
        ringlog::app::follow::run(&reader, true, StartPos::Last(20), Duration::from_millis(20))
            .map_err(|e| format!("{e}"))
    } else {
        let err = Command::new("tail")
            .arg("-F")
            .arg("-n")
            .arg("20")
            .arg(&log)
            .exec();
        Err(format!("无法运行 tail: {err}"))
    }
}

pub fn remove_symlink(path: &Path) -> bool {
    if crate::state::is_symlink(path) {
        let _ = fs::remove_file(path);
        true
    } else {
        false
    }
}
