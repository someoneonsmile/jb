//! 内部模式：作为新会话首进程运行任务，把输出写入日志。

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use ringlog::engine::{LineSplitter, Ring};

fn spawn(command: &[OsString], stdout: Stdio, stderr: Stdio) -> io::Result<std::process::Child> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "内部命令缺少要执行的命令"))?;
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
}

pub fn run(
    pid_path: &Path,
    log_path: &Path,
    max: u64,
    command: &[OsString],
) -> io::Result<ExitCode> {
    fs::write(pid_path, std::process::id().to_string())?;

    if max > 0 {
        let mut ring = Ring::open(log_path, max, false)?;
        let (reader, writer) = UnixStream::pair()?;
        let err_writer = writer.try_clone()?;
        let writer: std::os::fd::OwnedFd = writer.into();
        let err_writer: std::os::fd::OwnedFd = err_writer.into();
        let mut child = spawn(command, Stdio::from(writer), Stdio::from(err_writer))?;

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
            .open(log_path)?;
        let err = file.try_clone()?;
        let mut child = spawn(command, Stdio::from(file), Stdio::from(err))?;
        let status = child.wait()?;
        Ok(exit_code(status))
    }
}

fn exit_code(status: std::process::ExitStatus) -> ExitCode {
    status
        .code()
        .and_then(|c| u8::try_from(c).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}
