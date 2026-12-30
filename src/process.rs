//! /proc 判活与进程组信号。

use std::fs;
use std::io;
use std::thread;
use std::time::Duration;

/// 读 /proc/PID/stat 的启动时间（第 22 字段）。
pub fn proc_start(pid: u32) -> Option<String> {
    let data = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = data.rsplit_once(')')?.1;
    // 去掉 ')' 后从 state 开始数，starttime 是第 20 个字段（0-based 19）。
    after.split_whitespace().nth(19).map(str::to_string)
}

pub fn pid_exists(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

pub fn pid_alive(pid: u32, saved_start: &str) -> bool {
    if pid <= 1 || saved_start.is_empty() || !pid_exists(pid) {
        return false;
    }
    proc_start(pid).as_deref() == Some(saved_start)
}

/// 进程组内当前进程数（含组长）。
pub fn count_group(pgid: u32) -> usize {
    let Ok(entries) = fs::read_dir("/proc") else {
        return 0;
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(data) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, after)) = data.rsplit_once(')') else {
            continue;
        };
        if after
            .split_whitespace()
            .nth(2)
            .and_then(|v| v.parse::<u32>().ok())
            == Some(pgid)
        {
            count += 1;
        }
    }
    count
}

pub struct TerminateOutcome {
    pub count: usize,
    pub stopped: bool,
}

/// 向进程组发 TERM，超时补 KILL；以会话首进程是否退出作为结束判据。
pub fn terminate_group(pgid: u32, saved_start: &str) -> TerminateOutcome {
    if pgid <= 1 {
        return TerminateOutcome {
            count: 0,
            stopped: false,
        };
    }
    let count = count_group(pgid);
    unsafe {
        libc::kill(-(pgid as libc::pid_t), libc::SIGTERM);
    }
    let mut i = 0;
    while pid_alive(pgid, saved_start) && i < 100 {
        thread::sleep(Duration::from_millis(50));
        i += 1;
    }
    if pid_alive(pgid, saved_start) {
        unsafe {
            libc::kill(-(pgid as libc::pid_t), libc::SIGKILL);
        }
        thread::sleep(Duration::from_millis(200));
    }
    TerminateOutcome {
        count,
        stopped: !pid_alive(pgid, saved_start),
    }
}
