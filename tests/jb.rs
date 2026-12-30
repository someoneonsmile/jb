//! 黑盒测试：通过真实二进制验证 jb 的生命周期、重启语义、日志与清理。

use std::fs;
use std::path::PathBuf;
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

    fn start(&self, name: &str, cmd: &str) {
        self.ok(&[name, cmd]);
    }

    fn stop(&self, name: &str) {
        let _ = self.ok(&["-s", name]);
    }

    fn drop_job(&self, name: &str) {
        let _ = self.ok(&["-d", name]);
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
    env.start("demo", "printf 'one\\ntwo\\nthree\\n'; sleep 30");

    let list = env.ok(&[]);
    assert!(list.contains("demo"), "{list}");
    assert!(list.contains("running"), "{list}");
    assert!(list.contains("keep"), "{list}");

    assert_eq!(env.ok(&["-n"]), "demo\n");
    assert_eq!(env.ok(&["-l", "demo", "2"]), "two\nthree\n");
    assert!(env.ok(&["-l", "demo"]).contains("one"));

    env.stop("demo");
    let list = env.ok(&[]);
    assert!(list.contains("stopped"), "{list}");
    assert!(list.contains("demo"), "{list}");

    env.ok(&["-r", "demo"]);
    assert!(env.ok(&[]).contains("running"));

    env.stop("demo");
    env.drop_job("demo");
    assert!(env.ok(&[]).contains("还没有登记任何任务"));
}

#[test]
fn kill_keeps_record_and_restart_starts_again() {
    let env = Env::new();
    env.start("k", "sleep 30");
    env.ok(&["-k", "k"]);

    let list = env.ok(&[]);
    assert!(list.contains("exited"), "{list}");
    assert!(list.contains("keep"), "{list}");

    env.ok(&["-r", "k"]);
    assert!(env.ok(&[]).contains("running"));
    env.stop("k");
    env.drop_job("k");
}

#[test]
fn restart_all_skips_stopped_and_ra_includes_it() {
    let env = Env::new();
    env.start("a", "sleep 30");
    env.start("b", "sleep 30");
    env.stop("a");

    let out = env.ok(&["-r"]);
    assert!(out.contains("显式停止已跳过"), "{out}");
    let list = env.ok(&[]);
    assert!(list.contains("stopped"), "{list}");
    assert_eq!(list.matches("running").count(), 1, "{list}");

    env.ok(&["-ra"]);
    let list = env.ok(&[]);
    assert_eq!(list.matches("running").count(), 2, "{list}");
    assert!(!list.contains("stopped"), "{list}");

    env.stop("a");
    env.stop("b");
    env.drop_job("a");
    env.drop_job("b");
}

#[test]
fn temp_task_is_dropped_on_stop_and_clean_removes_crashed() {
    let env = Env::new();
    let out = env.ok(&["-t", "tmp", "sleep 30"]);
    assert!(out.contains("临时"), "{out}");
    env.stop("tmp");
    assert_eq!(env.ok(&["-n"]), "");

    env.ok(&["-t", "crash", "sleep 0.4"]);
    // 等它自然退出，留下 exited 运行记录。
    thread::sleep(Duration::from_millis(600));
    let list = env.ok(&[]);
    assert!(list.contains("exited"), "{list}");
    assert!(!list.contains("tmp"), "{list}");
    env.ok(&["-c"]);
    assert_eq!(env.ok(&["-n"]), "");
}

#[test]
fn clean_keeps_persistent_definition() {
    let env = Env::new();
    env.start("keep", "sleep 30");
    let out = env.ok(&["-c"]);
    assert!(out.contains("保留"), "{out}");
    assert_eq!(env.ok(&["-n"]), "keep\n");
    env.stop("keep");
    env.drop_job("keep");
}

#[test]
fn plain_log_mode_and_switching() {
    let env = Env::new();
    env.start("p", "echo plain; sleep 30");
    assert!(env.ok(&["-l", "p"]).contains("plain"));
    env.stop("p");

    let out = env.run_env(&["-r", "p"], &[("JB_LOG_MAX", "0")]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(env.ok(&["-l", "p"]).contains("plain"));
    assert!(env.jb_dir().join("p/log").is_file());
    env.stop("p");
    env.drop_job("p");
}

#[test]
fn invalid_name_and_missing_job_errors() {
    let env = Env::new();
    let out = env.run(&["../evil", "echo x"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("非法"), "{}", stderr(&out));
    assert!(!env.state_home().join("evil").exists());

    let out = env.run(&["-s", "missing"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("没有名为"), "{}", stderr(&out));

    let out = env.run(&["-l", "missing"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("日志"), "{}", stderr(&out));
}

#[test]
fn log_max_below_minimum_is_clamped() {
    let env = Env::new();
    let out = env.run_env(&["m", "sleep 30"], &[("JB_LOG_MAX", "100")]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("8192"), "{}", stderr(&out));
    let size = fs::metadata(env.jb_dir().join("m/log")).unwrap().len();
    assert_eq!(size, 8192);
    env.stop("m");
    env.drop_job("m");
}
