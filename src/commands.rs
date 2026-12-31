//! 各子命令的实现：启动、停止、杀进程、重启、删除、清理、列表与日志。

use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime};

use crate::log;
use crate::process;
use crate::state::{Inspection, State, Store, check_name, is_symlink, is_uint, valid_name};

const JOB_FILES: [&str; 6] = ["pid", "start", "cmd", "temp", "log", "log.lock"];

/// 状态目录下所有带 cmd 文件的任务名（含非法名与符号链接目录），按名字排序。
fn all_entries(store: &Store) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    let entries = fs::read_dir(store.root())
        .map_err(|e| format!("无法读取状态目录 {}: {e}", store.root().display()))?;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !store.cmd_path(&name).exists() {
            continue;
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// 把命令的 argv 拼成一行，仅用于列表展示。
fn display_cmd(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn print_names(store: &Store) -> Result<(), String> {
    for name in all_entries(store)? {
        if !valid_name(&name) || is_symlink(&store.dir(&name)) {
            continue;
        }
        println!("{name}");
    }
    Ok(())
}

/// 所有合法且非符号链接的任务名（--all 用），跳过非法记录和符号链接目录。
pub fn all_names(store: &Store) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for name in all_entries(store)? {
        if !valid_name(&name) {
            eprintln!("jb: 跳过非法记录 {name}");
            continue;
        }
        let dir = store.dir(&name);
        if is_symlink(&dir) {
            eprintln!("jb: 跳过符号链接目录 {}", dir.display());
            continue;
        }
        names.push(name);
    }
    Ok(names)
}

fn fmt_dur(s: u64) -> String {
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else if s < 86400 {
        let h = s / 3600;
        let m = (s % 3600) / 60;
        format!("{h}h{m}m")
    } else {
        let d = s / 86400;
        let h = (s % 86400) / 3600;
        format!("{d}d{h}h")
    }
}

fn uptime_secs(store: &Store, name: &str) -> u64 {
    fs::metadata(store.pid_path(name))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn print_table(rows: &[[String; 6]]) {
    let mut widths = [0usize; 6];
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            print!("{cell}");
            if i < 5 {
                let pad = widths[i].saturating_sub(cell.chars().count());
                print!("{}  ", " ".repeat(pad));
            }
        }
        println!();
    }
}

pub fn list(store: &Store) -> Result<(), String> {
    let entries = all_entries(store)?;
    if entries.is_empty() {
        println!("（还没有登记任何任务。用 jb <名字> <命令...> 起一个）");
        return Ok(());
    }

    let header = ["NAME", "PID", "TYPE", "STATUS", "UP", "COMMAND"].map(str::to_string);
    let mut rows = vec![header];
    let (mut dead, mut dead_tmp, mut unver, mut stopped) = (0usize, 0usize, 0usize, 0usize);

    for name in entries {
        if !valid_name(&name) {
            continue;
        }
        let dir = store.dir(&name);
        if is_symlink(&dir) {
            eprintln!("jb: 跳过符号链接目录 {}", dir.display());
            continue;
        }
        let ins = store.inspect(&name);
        let typ = if ins.temp { "temp" } else { "keep" };
        let cmd: String = display_cmd(&store.read_cmd_args(&name))
            .chars()
            .take(70)
            .collect();
        let row = match ins.state {
            State::Running => {
                let up = fmt_dur(uptime_secs(store, &name));
                [
                    name.clone(),
                    ins.pid_display.clone(),
                    typ.to_string(),
                    "running".to_string(),
                    up,
                    cmd,
                ]
            }
            State::Unverified => {
                unver += 1;
                [
                    name.clone(),
                    ins.pid_display.clone(),
                    typ.to_string(),
                    "unverified".to_string(),
                    "-".to_string(),
                    cmd,
                ]
            }
            State::Exited => {
                dead += 1;
                if ins.temp {
                    dead_tmp += 1;
                }
                [
                    name.clone(),
                    ins.pid_display.clone(),
                    typ.to_string(),
                    "exited".to_string(),
                    "-".to_string(),
                    cmd,
                ]
            }
            _ => {
                stopped += 1;
                [
                    name.clone(),
                    ins.pid_display.clone(),
                    typ.to_string(),
                    "stopped".to_string(),
                    "-".to_string(),
                    cmd,
                ]
            }
        };
        rows.push(row);
    }
    print_table(&rows);

    if dead > 0 {
        println!("\n有 {dead} 个已退出（崩溃或关机留下的运行记录），jb restart <名字> 可重新拉起");
        if dead_tmp > 0 {
            println!("其中 {dead_tmp} 个临时任务可用 jb clean 清掉记录");
        }
    }
    if stopped > 0 {
        println!(
            "\n有 {stopped} 个已显式停止：jb restart 会跳过它们，jb restart --all 连它们一起拉起，jb restart <名字> 单独拉起，jb rm <名字> 删除记录"
        );
    }
    if unver > 0 {
        println!(
            "\n有 {unver} 个无法校验（pid 还活着但缺启动时间），jb stop/kill/rm 不会动它们；\n核对无误后手工删掉 {}/<名字>/pid 和 <名字>/start 即可",
            store.root().display()
        );
    }
    Ok(())
}

pub fn start(store: &Store, name: &str, temp: bool, cmd: &[OsString]) -> Result<(), String> {
    if name.is_empty() || cmd.is_empty() {
        return Err("用法：jb start [--temp] <名字> -- <命令...>".to_string());
    }
    check_name(name)?;

    let ins = store.inspect(name);
    match ins.state {
        State::Running => {
            return Err(format!(
                "'{name}' 已经在跑（pid {}）；要重启用 jb restart {name}",
                ins.pid_display
            ));
        }
        State::Unverified => {
            return Err(format!(
                "'{name}' 的 pid 记录还活着但缺启动时间，无法确认是否在跑；先核对 {}",
                store.pid_path(name).display()
            ));
        }
        State::Link => {
            return Err(format!(
                "{} 是符号链接，拒绝使用",
                store.dir(name).display()
            ));
        }
        _ => {}
    }

    let dir = store.dir(name);
    fs::create_dir_all(&dir).map_err(|_| format!("无法创建目录 {}", dir.display()))?;
    let _ = fs::set_permissions(&dir, Permissions::from_mode(0o700));

    for file in JOB_FILES {
        let path = dir.join(file);
        if log::remove_symlink(&path) {
            eprintln!("jb: 已移除符号链接 {}", path.display());
        }
    }
    let _ = fs::remove_file(store.pid_path(name));
    let _ = fs::remove_file(store.start_path(name));

    if temp {
        let _ = fs::write(store.temp_path(name), "");
    } else {
        let _ = fs::remove_file(store.temp_path(name));
    }

    let mut max = log::env_max();
    if max > 0 && max < 8192 {
        eprintln!("jb: JB_LOG_MAX={max} 小于 ringlog 最小值 8192，按 8192 处理");
        max = 8192;
    }
    log::prepare(&store.log_path(name), max)?;

    let mut cmd_bytes = Vec::new();
    for arg in cmd {
        cmd_bytes.extend_from_slice(arg.as_bytes());
        cmd_bytes.push(0);
    }
    fs::write(store.cmd_path(name), cmd_bytes)
        .map_err(|e| format!("无法写入 {}: {e}", store.cmd_path(name).display()))?;

    let exe = std::env::current_exe().map_err(|e| format!("无法定位 jb 可执行文件: {e}"))?;
    let mut command = Command::new(exe);
    command
        .arg("internal-run")
        .arg("--pid-file")
        .arg(store.pid_path(name))
        .arg("--log-file")
        .arg(store.log_path(name))
        .arg("--log-max")
        .arg(max.to_string())
        .arg("--")
        .args(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let _child = command
        .spawn()
        .map_err(|e| format!("启动 '{name}' 失败: {e}"))?;

    let pid_path = store.pid_path(name);
    let mut pid_raw = String::new();
    for _ in 0..100 {
        if let Ok(text) = fs::read_to_string(&pid_path) {
            let text = text.trim().to_string();
            if !text.is_empty() {
                pid_raw = text;
                break;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    let pid = pid_raw
        .parse::<u32>()
        .map_err(|_| format!("'{name}' 启动失败，没拿到 pid"))?;

    let start_path = store.start_path(name);
    let mut have_start = false;
    for _ in 0..50 {
        if let Some(st) = process::proc_start(pid)
            && fs::write(&start_path, st).is_ok()
        {
            have_start = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    thread::sleep(Duration::from_millis(150));
    if !have_start {
        eprintln!(
            "jb: {name} 已启动（pid={pid}），但读不到启动时间，无法校验；该记录会显示 unverified"
        );
        return Ok(());
    }
    if store.inspect(name).state != State::Running {
        eprintln!("jb: '{name}' 启动后立刻退出了，日志：");
        let mut err = io::stderr().lock();
        let _ = log::show(store, name, 8, &mut err);
        return Err(String::new());
    }

    let log_path = store.log_path(name);
    if temp {
        println!(
            "jb: 已启动 {name}（临时）  pid={pid}  日志={}（jb stop 后连记录一起丢弃）",
            log_path.display()
        );
    } else {
        println!(
            "jb: 已启动 {name}（持久）  pid={pid}  日志={}（jb stop 后记录保留，可 jb restart 再拉起）",
            log_path.display()
        );
    }
    Ok(())
}

fn pid_bad_message(store: &Store, name: &str, ins: &Inspection, clear_note: bool) -> String {
    if is_uint(&ins.pid_raw) {
        format!(
            "{}/pid 指向 pgid {}（0/1 会波及整个会话或全系统），拒绝发送信号",
            store.dir(name).display(),
            ins.pid_raw
        )
    } else if clear_note {
        format!(
            "{}/pid 内容非法（'{}'），不发送信号，已清掉记录",
            store.dir(name).display(),
            ins.pid_raw
        )
    } else {
        format!(
            "{}/pid 内容非法（'{}'），不发送信号",
            store.dir(name).display(),
            ins.pid_raw
        )
    }
}

pub fn stop(store: &Store, name: &str) -> Result<(), String> {
    check_name(name)?;
    let ins = store.inspect(name);
    match ins.state {
        State::Link => {
            return Err(format!(
                "{} 是符号链接，拒绝操作",
                store.dir(name).display()
            ));
        }
        State::Stopped => {
            println!(
                "jb: '{name}' 已经停下了（jb restart {name} 可再拉起，jb rm {name} 可删除记录）"
            );
            return Ok(());
        }
        State::Missing => return Err(format!("没有名为 '{name}' 的任务")),
        _ => {}
    }
    if ins.pid_bad {
        if ins.temp {
            let _ = store.drop_record(name);
        } else {
            let _ = store.clear_run_record(name);
        }
        return Err(pid_bad_message(store, name, &ins, true));
    }
    if ins.state == State::Unverified {
        return Err(format!(
            "'{name}' 的 pid {} 还活着，但缺启动时间无法确认是它；不发送信号，记录保留",
            ins.pid_display
        ));
    }
    if ins.state == State::Exited {
        if ins.temp {
            let _ = store.drop_record(name);
            println!("jb: '{name}' 早已退出（临时任务记录已清）");
        } else {
            let _ = store.clear_run_record(name);
            println!("jb: '{name}' 早已退出（运行记录已清，定义保留：jb restart {name} 可再拉起）");
        }
        return Ok(());
    }

    let pid = ins.pid.ok_or_else(|| format!("'{name}' 的 pid 记录非法"))?;
    let outcome = process::terminate_group(pid, &ins.start);
    if !outcome.stopped {
        return Err(format!("停不掉 '{name}'（pid {pid}），可能被 D 状态卡住"));
    }
    if ins.temp {
        let _ = store.drop_record(name);
        println!(
            "jb: 已停止 {name}（pid {pid}，整组 {} 个进程），临时任务记录已丢弃",
            outcome.count
        );
    } else {
        let _ = store.clear_run_record(name);
        println!(
            "jb: 已停止 {name}（pid {pid}，整组 {} 个进程），定义保留：jb restart {name} 可再拉起，jb rm {name} 可删除",
            outcome.count
        );
    }
    Ok(())
}

pub fn kill(store: &Store, name: &str) -> Result<(), String> {
    check_name(name)?;
    let ins = store.inspect(name);
    match ins.state {
        State::Link => {
            return Err(format!(
                "{} 是符号链接，拒绝操作",
                store.dir(name).display()
            ));
        }
        State::Missing => return Err(format!("没有名为 '{name}' 的任务")),
        State::Stopped => {
            println!("jb: '{name}' 已经停下了（jb restart {name} 可再拉起）");
            return Ok(());
        }
        State::Unverified => {
            return Err(format!(
                "'{name}' 的 pid {} 还活着，但缺启动时间无法确认是它；不发送信号，记录保留",
                ins.pid_display
            ));
        }
        State::Exited => {
            println!("jb: '{name}' 早已退出（运行记录保留）");
            return Ok(());
        }
        _ => {}
    }
    if ins.pid_bad {
        return Err(pid_bad_message(store, name, &ins, false));
    }
    let pid = ins.pid.ok_or_else(|| format!("'{name}' 的 pid 记录非法"))?;
    let outcome = process::terminate_group(pid, &ins.start);
    if !outcome.stopped {
        return Err(format!("杀不掉 '{name}'（pid {pid}），可能被 D 状态卡住"));
    }
    if ins.temp {
        println!(
            "jb: 已终止 {name} 的进程（pid {pid}，整组 {} 个进程），运行记录保留（临时任务可用 jb clean 清理）",
            outcome.count
        );
    } else {
        println!(
            "jb: 已终止 {name} 的进程（pid {pid}，整组 {} 个进程），运行记录保留：jb restart {name} 可重新拉起，jb rm {name} 可删除",
            outcome.count
        );
    }
    Ok(())
}

pub fn restart(store: &Store, name: &str) -> Result<(), String> {
    check_name(name)?;
    let dir = store.dir(name);
    if is_symlink(&dir) {
        return Err(format!("{} 是符号链接，拒绝使用", dir.display()));
    }
    let cmd_path = store.cmd_path(name);
    if !cmd_path.is_file() {
        return Err(format!("没有名为 '{name}' 的任务记录"));
    }
    if is_symlink(&cmd_path) {
        return Err(format!("{} 是符号链接，拒绝按它执行", cmd_path.display()));
    }
    let cmd = store.read_cmd_args(name);
    if cmd.is_empty() {
        return Err(format!("'{name}' 的命令记录是空的"));
    }
    let ins = store.inspect(name);
    let temp = ins.temp;

    if ins.state == State::Running {
        let _ = stop(store, name);
        if store.inspect(name).state == State::Running {
            return Err(format!("'{name}' 没停下来，放弃重启"));
        }
    } else {
        println!("jb: '{name}' 当前没在跑，直接启动");
    }
    start(store, name, temp, &cmd)
}

/// 重启全部任务；默认跳过被 jb stop 显式停止的任务，include_stopped 为真时一并拉起。
pub fn restart_all(store: &Store, include_stopped: bool) -> Result<(), String> {
    let entries = all_entries(store)?;
    let mut targets = Vec::new();
    let mut stopped = 0usize;
    for name in entries {
        if !valid_name(&name) {
            eprintln!("jb: 跳过非法记录 {name}");
            continue;
        }
        let dir = store.dir(&name);
        if is_symlink(&dir) {
            eprintln!("jb: 跳过符号链接目录 {}", dir.display());
            continue;
        }
        if !include_stopped && store.inspect(&name).state == State::Stopped {
            stopped += 1;
            continue;
        }
        targets.push(name);
    }
    if targets.is_empty() {
        if stopped > 0 {
            println!(
                "jb: 没有需要重启的任务（{stopped} 个已显式停止的任务被跳过，jb restart --all 可连同它们一起重启）"
            );
        } else {
            println!("jb: 没有可重启的任务（还没有登记任何任务，或者记录都被 jb rm 删掉了）");
        }
        return Ok(());
    }
    let total = targets.len();
    if stopped > 0 {
        println!(
            "jb: 重启 {total} 个任务（跳过 {stopped} 个已显式停止的，jb restart --all 可连同它们一起重启）"
        );
    } else {
        println!("jb: 重启全部 {total} 个任务");
    }

    let (mut ok, mut fail, mut unver) = (0usize, 0usize, 0usize);
    for name in targets {
        let ins = store.inspect(&name);
        if ins.state == State::Unverified {
            eprintln!("jb: 跳过 {name}（pid 还活着但缺启动时间，无法确认）");
            unver += 1;
            continue;
        }
        println!("\n── {name} ──");
        match restart(store, &name) {
            Ok(()) => ok += 1,
            Err(e) => {
                if !e.is_empty() {
                    eprintln!("jb: {e}");
                }
                fail += 1;
            }
        }
    }

    let mut summary = format!("\n共 {total} 个：{ok} 个成功");
    if fail > 0 {
        summary.push_str(&format!("，{fail} 个失败"));
    }
    if unver > 0 {
        summary.push_str(&format!("，{unver} 个跳过"));
    }
    println!("{summary}");
    Ok(())
}

pub fn clean(store: &Store) -> Result<(), String> {
    let (mut cleaned, mut kept) = (0usize, 0usize);
    for name in all_entries(store)? {
        if !valid_name(&name) {
            eprintln!("jb: 跳过非法记录 {name}");
            continue;
        }
        let dir = store.dir(&name);
        if is_symlink(&dir) {
            continue;
        }
        let ins = store.inspect(&name);
        if !ins.temp {
            kept += 1;
            continue;
        }
        if ins.state == State::Running {
            continue;
        }
        if ins.state == State::Unverified {
            eprintln!("jb: 跳过 {name}（pid 还活着但缺启动时间，无法确认）");
            continue;
        }
        let _ = store.drop_record(&name);
        println!("已清理 {name}");
        cleaned += 1;
    }
    if cleaned == 0 {
        println!("没有需要清理的临时任务");
    }
    if kept > 0 {
        println!(
            "保留了 {kept} 个持久任务的定义（要删用 jb rm <名字>，要重启用 jb restart <名字>）"
        );
    }
    Ok(())
}

pub fn remove(store: &Store, name: &str) -> Result<(), String> {
    check_name(name)?;
    let ins = store.inspect(name);
    match ins.state {
        State::Link => {
            return Err(format!(
                "{} 是符号链接，拒绝操作",
                store.dir(name).display()
            ));
        }
        State::Missing => return Err(format!("没有名为 '{name}' 的任务记录")),
        State::Unverified => {
            return Err(format!(
                "'{name}' 的 pid {} 还活着，但缺启动时间无法确认是它；不发送信号，记录保留",
                ins.pid_display
            ));
        }
        State::Running => {
            if ins.pid_bad {
                return Err(pid_bad_message(store, name, &ins, false));
            }
            let pid = ins.pid.ok_or_else(|| format!("'{name}' 的 pid 记录非法"))?;
            let outcome = process::terminate_group(pid, &ins.start);
            if !outcome.stopped {
                return Err(format!("停不掉 '{name}'（pid {pid}），记录保留"));
            }
            store
                .drop_record(name)
                .map_err(|e| format!("无法删除 {}: {e}", store.dir(name).display()))?;
            println!(
                "jb: 已删除 {name}（pid {pid}，整组 {} 个进程已终止）",
                outcome.count
            );
            return Ok(());
        }
        _ => {}
    }
    store
        .drop_record(name)
        .map_err(|e| format!("无法删除 {}: {e}", store.dir(name).display()))?;
    println!("jb: 已删除 {name} 的记录");
    Ok(())
}

pub fn show_log(store: &Store, name: &str, lines: u64) -> Result<(), String> {
    check_name(name)?;
    let mut out = io::stdout().lock();
    log::show(store, name, lines, &mut out)
}

pub fn follow_log(store: &Store, name: &str, lines: u64) -> Result<(), String> {
    check_name(name)?;
    log::follow(store, name, lines)
}
