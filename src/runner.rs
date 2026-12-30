//! 内部模式：作为新会话首进程运行任务，把输出写入日志。

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitCode, Stdio};

use ringlog::engine::{LineSplitter, Ring};

pub fn run(args: &[OsString]) -> ExitCode {
    match run_inner(args) {
        Ok(code) => ExitCode::from(code),
        Err(_) => ExitCode::FAILURE,
    }
}

fn run_inner(args: &[OsString]) -> io::Result<u8> {
    if args.len() != 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "内部命令参数错误",
        ));
    }
    let pid_path = &args[0];
    let log_path = &args[1];
    let max = args[2]
        .to_str()
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "日志上限非法"))?;
    let cmd = args[3]
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "命令不是 UTF-8"))?;
    let log_path = std::path::PathBuf::from(log_path);

    fs::write(pid_path, std::process::id().to_string())?;

    if max > 0 {
        let mut ring = Ring::open(&log_path, max, false)?;
        let (reader, writer) = UnixStream::pair()?;
        let err_writer = writer.try_clone()?;
        let writer: std::os::fd::OwnedFd = writer.into();
        let err_writer: std::os::fd::OwnedFd = err_writer.into();
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(writer))
            .stderr(Stdio::from(err_writer))
            .spawn()?;
        drop(child.stdin.take());

        let mut splitter = LineSplitter::new(ring.capacity());
        let mut reader = io::BufReader::new(reader);
        let mut buf = [0u8; 8192];
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            splitter.feed(&buf[..n]);
            ring.append(splitter.take(false))?;
        }
        ring.append(splitter.take(true))?;
        let status = child.wait()?;
        Ok(exit_code(status))
    } else {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)?;
        let err = file.try_clone()?;
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err))
            .spawn()?;
        let status = child.wait()?;
        Ok(exit_code(status))
    }
}

fn exit_code(status: std::process::ExitStatus) -> u8 {
    status
        .code()
        .and_then(|c| u8::try_from(c).ok())
        .unwrap_or(1)
}
