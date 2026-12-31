//! 黑盒测试：通过真实二进制验证 jb 的生命周期、重启语义、日志与清理。

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Env {
    root: PathBuf,
}

impl Env {
    fn new() -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("jb-test-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn state_home(&self) -> PathBuf {
        self.root.join("state")
    }

    fn jb_dir(&self) -> PathBuf {
        self.state_home().join("jb")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_env(args, &[])
    }

    fn run_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_jb"));
        cmd.args(args)
            .env("XDG_STATE_HOME", self.state_home())
            .env_remove("JB_LOG_MAX");
        for (key, value) in envs {
            cmd.env(key, value);
        }
        cmd.output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "jb {:?} 失败\nstdout: {}\nstderr: {}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    fn start(&self, name: &str, cmd: &[&str]) {
        let mut args = vec!["start", name, "--"];
        args.extend_from_slice(cmd);
        let _ = self.ok(&args);
    }

    fn stop(&self, name: &str) {
        let _ = self.ok(&["stop", name]);
    }

    fn rm(&self, name: &str) {
        let _ = self.ok(&["rm", name]);
    }

    fn write_script(&self, body: &str) -> String {
        let path = self.root.join("script.sh");
        fs::write(&path, body).unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
        path.to_str().unwrap().to_string()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[test]
fn lifecycle_start_list_log_stop_restart_drop() {
    let env = Env::new();
    env.start(
        "demo",
        &["sh", "-c", "printf 'one\\ntwo\\nthree\\n'; sleep 30"],
    );

    let list = env.ok(&[]);
    assert!(list.contains("demo"), "{list}");
    assert!(list.contains("running"), "{list}");
    assert!(list.contains("keep"), "{list}");

    assert_eq!(env.ok(&["list", "--names"]), "demo\n");
    assert_eq!(env.ok(&["log", "-n", "2", "demo"]), "two\nthree\n");
    assert!(env.ok(&["log", "demo"]).contains("one"));

    env.stop("demo");
    let list = env.ok(&[]);
    assert!(list.contains("stopped"), "{list}");
    assert!(list.contains("demo"), "{list}");

    env.ok(&["restart", "demo"]);
    assert!(env.ok(&[]).contains("running"));

    env.stop("demo");
    env.rm("demo");
    assert!(env.ok(&[]).contains("还没有登记任何任务"));
}

#[test]
fn kill_keeps_record_and_restart_starts_again() {
    let env = Env::new();
    env.start("k", &["sleep", "30"]);
    env.ok(&["kill", "k"]);

    let list = env.ok(&[]);
    assert!(list.contains("exited"), "{list}");
    assert!(list.contains("keep"), "{list}");

    env.ok(&["restart", "k"]);
    assert!(env.ok(&[]).contains("running"));
    env.stop("k");
    env.rm("k");
}

#[test]
fn restart_all_includes_stopped() {
    let env = Env::new();
    env.start("a", &["sleep", "30"]);
    env.start("b", &["sleep", "30"]);
    env.stop("a");

    env.ok(&["restart", "--all"]);
    let list = env.ok(&[]);
    assert_eq!(list.matches("running").count(), 2, "{list}");
    assert!(!list.contains("stopped"), "{list}");

    env.stop("a");
    env.stop("b");
    env.rm("a");
    env.rm("b");
}

#[test]
fn restart_default_skips_stopped_and_all_includes_them() {
    let env = Env::new();
    env.start("a", &["sleep", "30"]);
    env.start("b", &["sleep", "30"]);
    env.stop("a");
    env.ok(&["kill", "b"]);

    env.ok(&["restart"]);
    let list = env.ok(&[]);
    assert!(list.contains("a") && list.contains("stopped"), "{list}");
    assert!(list.contains("b") && list.contains("running"), "{list}");

    env.ok(&["restart", "--all"]);
    let list = env.ok(&[]);
    assert_eq!(list.matches("running").count(), 2, "{list}");
    assert!(!list.contains("stopped"), "{list}");

    env.stop("a");
    env.stop("b");
    env.rm("a");
    env.rm("b");
}

#[test]
fn restart_all_conflicts_with_names() {
    let env = Env::new();
    let out = env.run(&["restart", "--all", "a"]);
    assert!(!out.status.success());
    // 无参数时重启全部未停止的任务（没有任务时也成功）。
    let out = env.run(&["restart"]);
    assert!(out.status.success());
}

#[test]
fn short_options_work() {
    let env = Env::new();
    let out = env.ok(&["start", "-t", "tmp", "--", "sleep", "30"]);
    assert!(out.contains("临时"), "{out}");
    assert_eq!(env.ok(&["list", "-n"]), "tmp\n");
    env.stop("tmp");

    env.start("a", &["sleep", "30"]);
    env.stop("a");
    env.ok(&["restart", "-a"]);
    assert!(env.ok(&[]).contains("running"));
    env.stop("a");
    env.rm("a");
}

#[test]
fn all_option_for_stop_kill_rm() {
    let env = Env::new();
    env.start("a", &["sleep", "30"]);
    env.start("b", &["sleep", "30"]);

    env.ok(&["stop", "-a"]);
    let list = env.ok(&[]);
    assert_eq!(list.matches("stopped").count(), 2, "{list}");

    env.ok(&["restart", "a"]);
    env.ok(&["restart", "b"]);
    env.ok(&["kill", "--all"]);
    let list = env.ok(&[]);
    assert_eq!(list.matches("exited").count(), 2, "{list}");

    env.ok(&["rm", "-a"]);
    assert!(env.ok(&[]).contains("还没有登记任何任务"));

    // --all 与任务名互斥，且必须提供目标。
    assert!(!env.run(&["stop", "--all", "a"]).status.success());
    assert!(!env.run(&["kill"]).status.success());
    assert!(!env.run(&["rm"]).status.success());
}

#[test]
fn temp_task_is_dropped_on_stop_and_clean_removes_crashed() {
    let env = Env::new();
    let out = env.ok(&["start", "--temp", "tmp", "--", "sleep", "30"]);
    assert!(out.contains("临时"), "{out}");
    env.stop("tmp");
    assert_eq!(env.ok(&["list", "--names"]), "");

    env.ok(&["start", "--temp", "crash", "--", "sleep", "0.4"]);
    // 等它自然退出，留下 exited 运行记录。
    thread::sleep(Duration::from_millis(600));
    let list = env.ok(&[]);
    assert!(list.contains("exited"), "{list}");
    assert!(!list.contains("tmp"), "{list}");
    env.ok(&["clean"]);
    assert_eq!(env.ok(&["list", "--names"]), "");
}

#[test]
fn clean_keeps_persistent_definition() {
    let env = Env::new();
    env.start("keep", &["sleep", "30"]);
    let out = env.ok(&["clean"]);
    assert!(out.contains("保留"), "{out}");
    assert_eq!(env.ok(&["list", "--names"]), "keep\n");
    env.stop("keep");
    env.rm("keep");
}

#[test]
fn plain_log_mode_and_switching() {
    let env = Env::new();
    env.start("p", &["sh", "-c", "echo plain; sleep 30"]);
    assert!(env.ok(&["log", "p"]).contains("plain"));
    env.stop("p");

    let out = env.run_env(&["restart", "p"], &[("JB_LOG_MAX", "0")]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(env.ok(&["log", "p"]).contains("plain"));
    assert!(env.jb_dir().join("p/log").is_file());
    env.stop("p");
    env.rm("p");
}

#[test]
fn invalid_name_and_missing_job_errors() {
    let env = Env::new();
    let out = env.run(&["start", "../evil", "--", "echo", "x"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("非法"), "{}", stderr(&out));
    assert!(!env.state_home().join("evil").exists());

    let out = env.run(&["stop", "missing"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("没有名为"), "{}", stderr(&out));

    let out = env.run(&["log", "missing"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("日志"), "{}", stderr(&out));
}

#[test]
fn implicit_start_is_rejected() {
    let env = Env::new();
    let out = env.run(&["demo", "sleep", "30"]);
    assert!(!out.status.success());
    assert_eq!(env.ok(&["list", "--names"]), "");
}

#[test]
fn command_argv_is_preserved_without_shell() {
    let env = Env::new();
    let script =
        env.write_script("#!/bin/sh\nfor arg in \"$@\"; do echo \"[$arg]\"; done\nsleep 30\n");
    env.start("argv", &[script.as_str(), "a | b", "two words"]);

    let log = env.ok(&["log", "argv"]);
    assert!(log.contains("[a | b]"), "{log}");
    assert!(log.contains("[two words]"), "{log}");

    env.ok(&["restart", "argv"]);
    let log = env.ok(&["log", "argv"]);
    assert!(log.matches("[a | b]").count() >= 2, "{log}");

    env.stop("argv");
    env.rm("argv");
}

#[test]
fn rm_stops_running_task_and_removes_record() {
    let env = Env::new();
    env.start("run", &["sleep", "30"]);
    let pid = fs::read_to_string(env.jb_dir().join("run/pid")).unwrap();
    let pid = pid.trim().to_string();

    let out = env.ok(&["rm", "run"]);
    assert!(out.contains("已删除"), "{out}");
    assert_eq!(env.ok(&["list", "--names"]), "");

    let mut gone = false;
    for _ in 0..100 {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            gone = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(gone, "pid {pid} 还在");

    let out = env.run(&["rm", "run"]);
    assert!(!out.status.success());
}

#[test]
fn legacy_shell_command_record_can_restart() {
    let env = Env::new();
    let dir = env.jb_dir().join("legacy");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("cmd"), "printf 'old\\n'; sleep 30\n").unwrap();

    env.ok(&["restart", "legacy"]);
    assert!(env.ok(&["log", "legacy"]).contains("old"));
    env.stop("legacy");
    env.rm("legacy");
}

#[test]
fn log_max_below_minimum_is_clamped() {
    let env = Env::new();
    let out = env.run_env(
        &["start", "m", "--", "sleep", "30"],
        &[("JB_LOG_MAX", "100")],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("8192"), "{}", stderr(&out));
    let size = fs::metadata(env.jb_dir().join("m/log")).unwrap().len();
    assert_eq!(size, 8192);
    env.stop("m");
    env.rm("m");
}
