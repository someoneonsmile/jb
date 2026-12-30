//! 状态目录与任务记录：路径、锁、任务状态判定。

use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, Permissions, TryLockError};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::process;

pub const MAX_NAME_LEN: usize = 64;

pub fn valid_name(n: &str) -> bool {
    if n.is_empty() || n.len() > MAX_NAME_LEN || n == "." || n == ".." || n.starts_with('-') {
        return false;
    }
    n.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

pub fn check_name(n: &str) -> Result<(), String> {
    if valid_name(n) {
        Ok(())
    } else {
        Err(format!(
            "名字 '{n}' 非法：只能用字母、数字、点、下划线、连字符，不能是 . 或 ..，也不能以 - 开头"
        ))
    }
}

pub fn is_uint(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Missing,
    Link,
    Stopped,
    Running,
    Exited,
    Unverified,
}

#[derive(Debug, Clone)]
pub struct Inspection {
    pub state: State,
    pub temp: bool,
    pub pid_raw: String,
    pub pid_display: String,
    pub pid_bad: bool,
    pub pid: Option<u32>,
    pub start: String,
}

impl Inspection {
    fn missing() -> Self {
        Self {
            state: State::Missing,
            temp: false,
            pid_raw: String::new(),
            pid_display: "?".to_string(),
            pid_bad: false,
            pid: None,
            start: String::new(),
        }
    }
}

pub struct LockGuard {
    _file: File,
}

pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn from_env() -> Result<Self, String> {
        let base = match env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
            Some(v) => PathBuf::from(v),
            None => {
                let home = env::var_os("HOME")
                    .ok_or_else(|| "无法确定状态目录：HOME 未设置".to_string())?;
                PathBuf::from(home).join(".local/state")
            }
        };
        Self::open(base.join("jb"))
    }

    pub fn open(root: PathBuf) -> Result<Self, String> {
        if is_symlink(&root) {
            return Err(format!("状态目录 {} 是符号链接，拒绝使用", root.display()));
        }
        fs::create_dir_all(&root).map_err(|_| format!("无法创建目录 {}", root.display()))?;
        let _ = fs::set_permissions(&root, Permissions::from_mode(0o700));
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    pub fn pid_path(&self, name: &str) -> PathBuf {
        self.dir(name).join("pid")
    }

    pub fn start_path(&self, name: &str) -> PathBuf {
        self.dir(name).join("start")
    }

    pub fn cmd_path(&self, name: &str) -> PathBuf {
        self.dir(name).join("cmd")
    }

    pub fn temp_path(&self, name: &str) -> PathBuf {
        self.dir(name).join("temp")
    }

    pub fn log_path(&self, name: &str) -> PathBuf {
        self.dir(name).join("log")
    }

    pub fn lock(&self) -> Result<LockGuard, String> {
        let path = self.root.join(".lock");
        if is_symlink(&path) {
            let _ = fs::remove_file(&path);
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| format!("无法打开锁文件 {}: {e}", path.display()))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(LockGuard { _file: file }),
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err("另一个 jb 正在操作状态目录，稍后再试".to_string());
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::Error(e)) => {
                    return Err(format!("无法锁定状态目录: {e}"));
                }
            }
        }
    }

    /// 现场判定任务状态；只读，不写文件、不发信号。
    pub fn inspect(&self, name: &str) -> Inspection {
        let mut ins = Inspection::missing();
        if !valid_name(name) {
            return ins;
        }
        let dir = self.dir(name);
        if is_symlink(&dir) {
            ins.state = State::Link;
            return ins;
        }

        let temp_path = self.temp_path(name);
        ins.temp = temp_path.exists() && !is_symlink(&temp_path);

        let pid_path = self.pid_path(name);
        let has_pid = pid_path.exists();
        let mut saved = String::new();
        if has_pid {
            let raw = fs::read_to_string(&pid_path).unwrap_or_default();
            let raw = raw.trim_end_matches(['\n', '\r']).to_string();
            ins.pid_raw = raw.clone();
            let numeric = is_uint(&raw);
            if numeric {
                ins.pid_display = raw.clone();
                ins.pid = raw.parse::<u32>().ok();
            } else {
                ins.pid_display = "?".to_string();
            }
            ins.pid_bad = !(numeric && ins.pid.is_some_and(|p| p > 1));
            saved = fs::read_to_string(self.start_path(name))
                .unwrap_or_default()
                .trim_end_matches(['\n', '\r'])
                .to_string();
            ins.start = saved.clone();
        }

        let cmd_exists = self.cmd_path(name).exists();
        let miss = if !has_pid && !ins.temp {
            State::Stopped
        } else {
            State::Exited
        };

        if !has_pid && !cmd_exists {
            ins.state = State::Missing;
        } else if saved.is_empty() {
            let pid_ok = ins
                .pid
                .map(|p| !ins.pid_bad && process::pid_exists(p))
                .unwrap_or(false);
            ins.state = if pid_ok { State::Unverified } else { miss };
        } else {
            let alive = ins
                .pid
                .map(|p| !ins.pid_bad && process::pid_alive(p, &saved))
                .unwrap_or(false);
            ins.state = if alive { State::Running } else { miss };
        }
        ins
    }

    /// 读取启动命令。新格式是 NUL 分隔的 argv；旧版本留下的单行
    /// shell 命令不含 NUL，按 `sh -c <原文>` 兼容。
    pub fn read_cmd_args(&self, name: &str) -> Vec<OsString> {
        let Ok(bytes) = fs::read(self.cmd_path(name)) else {
            return Vec::new();
        };
        if !bytes.contains(&0) {
            let text = String::from_utf8_lossy(&bytes);
            let text = text.trim_end_matches(['\n', '\r']);
            if text.is_empty() {
                return Vec::new();
            }
            return vec![
                OsString::from("sh"),
                OsString::from("-c"),
                OsString::from(text),
            ];
        }
        let mut args: Vec<OsString> = bytes
            .split(|b| *b == 0)
            .map(|part| OsString::from_vec(part.to_vec()))
            .collect();
        if args.last().is_some_and(|arg| arg.is_empty()) {
            args.pop();
        }
        args
    }

    pub fn drop_record(&self, name: &str) -> std::io::Result<()> {
        let d = self.dir(name);
        match fs::symlink_metadata(&d) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(meta) if meta.file_type().is_dir() => fs::remove_dir_all(&d),
            Ok(_) => fs::remove_file(&d),
        }
    }

    pub fn clear_run_record(&self, name: &str) -> std::io::Result<()> {
        let d = self.dir(name);
        if is_symlink(&d) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "任务目录是符号链接",
            ));
        }
        for file in [self.pid_path(name), self.start_path(name)] {
            match fs::remove_file(&file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
