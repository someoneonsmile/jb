// 命令行定义。
//
// 本文件同时被两处使用：
//   1. `src/main.rs` 里 `mod cli;`
//   2. `build.rs` 里 `include!("src/cli.rs");`（为了用 clap 生成补全和 man）
//
// 因此这里只能依赖 clap 与标准库，不能出现 `use crate::...`
// —— 否则 build.rs 编译会失败。

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// 极简后台任务登记簿
#[derive(Debug, Parser)]
#[command(
    name = "jb",
    version,
    about = "极简后台任务登记簿",
    override_usage = "jb <命令> [参数]",
    after_help = "持久 vs 临时（默认持久）：
  持久任务  jb start <名字> -- <命令...>。stop 之后定义和日志都留着，清单里显示
            stopped，jb restart <名字> 可以再拉起，只有 jb rm 会删掉记录。
  临时任务  jb start --temp <名字> -- <命令...>。stop 之后整条记录（含日志）被丢弃，
            就像从没启动过；运行中崩溃/关机留下的残留由 jb clean 清理。

命令按 argv 原样执行，不经过 shell；需要管道/重定向时显式使用 sh -c：
  jb start dsh-web -- dsh --profile web
  jb start asr-monitor -- sh -c 'asr --source monitor | subview --vertical'

日志：任务输出交给内置环形日志写进 <名字>/log，只保留最近 JB_LOG_MAX 字节。
      JB_LOG_MAX 默认 65536、最小 8192（单位字节，例如 1048576 = 1 MiB）；
      设 0 关闭上限，同一个文件改写成普通追加。写满后覆盖最旧，文件大小恒定，
      重启也接着写。查看元信息：ringlog --info ~/.local/state/jb/<名字>/log

状态含义：
  running    还在跑
  stopped    持久任务被 jb stop 显式停掉了，定义还在（jb restart <名字> 拉起，jb rm 删除）
  exited     进程不在了，但运行记录还在（崩溃、或者关机留下的）
             jb restart <名字> 可以重新拉起；临时任务用 jb clean 清掉
  unverified pid 还活着但缺启动时间，无法确认；jb stop/kill/rm 都不会动它，
             核对后手工删掉 <名字>/pid 和 <名字>/start 即可

重启：jb restart 重启全部未停止的任务；jb restart --all 连已显式停止的也一起重启。

数据目录：~/.local/state/jb/"
)]
pub struct Args {
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// 子命令。每个子命令自己声明参数，非法组合由 clap 在解析阶段拒绝。
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// 列出任务
    List {
        /// 只列出任务名，一行一个（给 shell 补全用）
        #[arg(short = 'n', long = "names")]
        names: bool,
    },
    /// 启动任务
    Start {
        /// 临时任务：stop 后连定义带日志一起丢弃
        #[arg(short = 't', long = "temp")]
        temp: bool,
        /// 任务名
        #[arg(value_name = "NAME")]
        name: String,
        /// 要执行的命令（`--` 之后原样作为 argv 执行，不经过 shell）
        #[arg(
            value_name = "CMD",
            last = true,
            required = true,
            num_args = 1..,
            allow_hyphen_values = true
        )]
        command: Vec<OsString>,
    },
    /// 停止任务（整组进程一起收）；持久任务保留定义
    Stop {
        /// 停止全部任务
        #[arg(short = 'a', long = "all", conflicts_with = "names")]
        all: bool,
        /// 任务名
        #[arg(
            value_name = "NAME",
            num_args = 1..,
            required_unless_present = "all",
            conflicts_with = "all"
        )]
        names: Vec<String>,
    },
    /// 只杀进程（整组），保留运行记录
    Kill {
        /// 终止全部任务
        #[arg(short = 'a', long = "all", conflicts_with = "names")]
        all: bool,
        /// 任务名
        #[arg(
            value_name = "NAME",
            num_args = 1..,
            required_unless_present = "all",
            conflicts_with = "all"
        )]
        names: Vec<String>,
    },
    /// 重启任务；不指定名字时重启全部未停止的任务
    Restart {
        /// 连同被 jb stop 显式停止的任务一起重启
        #[arg(short = 'a', long = "all", conflicts_with = "names")]
        all: bool,
        /// 任务名
        #[arg(
            value_name = "NAME",
            num_args = 1..,
            conflicts_with = "all"
        )]
        names: Vec<String>,
    },
    /// 停止进程并删除记录
    #[command(alias = "remove")]
    Rm {
        /// 删除全部任务的记录（运行中的先停止进程）
        #[arg(short = 'a', long = "all", conflicts_with = "names")]
        all: bool,
        /// 任务名
        #[arg(
            value_name = "NAME",
            num_args = 1..,
            required_unless_present = "all",
            conflicts_with = "all"
        )]
        names: Vec<String>,
    },
    /// 清掉临时任务退出后留下的记录和日志
    Clean,
    /// 查看任务输出
    Log {
        /// 持续跟随输出（Ctrl-C 只退出跟随，不杀任务）
        #[arg(short = 'f', long = "follow")]
        follow: bool,
        /// 显示最后多少行
        #[arg(
            short = 'n',
            long = "lines",
            value_name = "LINES",
            default_value_t = 50,
            value_parser = clap::value_parser!(u64).range(1..)
        )]
        lines: u64,
        /// 任务名
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// 内部模式：运行任务并写日志（不面向用户）
    #[command(name = "internal-run", hide = true)]
    InternalRun {
        #[arg(long = "pid-file", value_name = "PATH")]
        pid_file: PathBuf,
        #[arg(long = "log-file", value_name = "PATH")]
        log_file: PathBuf,
        #[arg(long = "log-max", value_name = "BYTES")]
        log_max: u64,
        #[arg(
            value_name = "CMD",
            last = true,
            required = true,
            num_args = 1..,
            allow_hyphen_values = true
        )]
        command: Vec<OsString>,
    },
}

/// 解析命令行。帮助/版本与参数错误都以 clap::Error 返回，由调用方打印并决定退出码。
pub fn parse<I>(args: I) -> Result<Command, clap::Error>
where
    I: IntoIterator<Item = OsString>,
{
    let argv = std::iter::once(OsString::from("jb")).chain(args);
    let args = Args::try_parse_from(argv)?;
    Ok(args.command.unwrap_or(Command::List { names: false }))
}
