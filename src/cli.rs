// 命令行定义。
//
// 本文件同时被两处使用：
//   1. `src/main.rs` 里 `mod cli;`
//   2. `build.rs` 里 `include!("src/cli.rs");`（为了用 clap 生成补全和 man）
//
// 因此这里只能依赖 clap 与标准库，不能出现 `use crate::...`
// —— 否则 build.rs 编译会失败。

use std::ffi::OsString;

use clap::Parser;
use clap::error::ErrorKind;

/// 极简后台任务登记簿
#[derive(Debug, Parser)]
#[command(
    name = "jb",
    version,
    about = "极简后台任务登记簿",
    override_usage = "jb [选项] <名字> <命令...>",
    after_help = "持久 vs 临时（默认持久）：
  持久任务  jb <名字> <命令...> 启动。jb -s 之后定义和日志都留着，清单里显示
            stopped，jb -r <名字> 可以再拉起（全量 jb -r 跳过显式停止的），
            只有 jb -d 会删掉记录。
  临时任务  jb -t <名字> <命令...> 启动。jb -s 之后整条记录（含日志）被丢弃，
            就像从没启动过；运行中崩溃/关机留下的残留由 jb -c 清理。
  标记跟任务走：jb -r 内部重启沿用原来的类型，不会被改成另一种。

日志：任务输出交给内置环形日志写进 <名字>/log，只保留最近 JB_LOG_MAX 字节。
      JB_LOG_MAX 默认 65536、最小 8192（单位字节，例如 1048576 = 1 MiB）；
      设 0 关闭上限，同一个文件改写成普通追加。写满后覆盖最旧，文件大小恒定，
      重启也接着写。查看元信息：ringlog --info ~/.local/state/jb/<名字>/log

状态含义：
  running  还在跑
  stopped  持久任务被 jb -s 显式停掉了，定义还在（jb -r <名字> 拉起，jb -d 删除）
  exited   进程不在了，但运行记录还在（崩溃、或者关机留下的）
           jb -r 可以重新拉起；临时任务用 jb -c 清掉
  unverified  pid 还活着但缺启动时间，无法确认；jb -s/-k/-c/-d 都不会动它，
              核对后手工删掉 <名字>/pid 和 <名字>/start 即可

例子：
  # 推荐写法：命令部分能用 TAB 补全，管道符用 \\| 转义
  jb asr-monitor asr --source monitor \\| subview --vertical --background-alpha 0
  jb dsh-web dsh --profile web

  # 也可以整条命令加引号（管道不用转义，但命令部分没有补全）
  jb asr-monitor 'asr --source monitor | subview --vertical --background-alpha 0'

  # 只想挂着、用完就不管的
  jb -t ffmpeg 'ffmpeg -i in.mp4 out.mkv'

  jb -l dsh-web
  jb -s dsh-web
  jb -r dsh-web
  jb -d dsh-web

数据目录：~/.local/state/jb/"
)]
pub struct Args {
    /// 看任务输出（默认最后 50 行），可再跟行数
    #[arg(short = 'l', long = "log", value_name = "NAME")]
    pub log: Option<String>,

    /// 持续跟随输出（Ctrl-C 只退出跟随，不杀任务）
    #[arg(short = 'f', long = "follow", value_name = "NAME")]
    pub follow: Option<String>,

    /// 停止任务（整组进程一起收）；持久任务保留定义
    #[arg(short = 's', long = "stop", value_name = "NAME")]
    pub stop: Option<String>,

    /// 只杀进程（整组），保留运行记录
    #[arg(short = 'k', long = "kill", value_name = "NAME")]
    pub kill: Option<String>,

    /// 重启任务；省略名字则重启全部
    #[arg(short = 'r', long = "restart")]
    pub restart: bool,

    /// 配合 -r：连被 jb -s 显式停止的任务一起重启
    #[arg(short = 'a', long = "all")]
    pub all: bool,

    /// 配合 -r -a 的长选项写法
    #[arg(long = "restart-all")]
    pub restart_all: bool,

    /// 启动临时任务：jb -s 后连定义带日志一起丢掉
    #[arg(short = 't', long = "temp")]
    pub temp: bool,

    /// 删除任务记录（持久任务的定义只能这样删）
    #[arg(short = 'd', long = "drop", value_name = "NAME")]
    pub drop: Option<String>,

    /// 清掉临时任务退出后留下的记录和日志
    #[arg(short = 'c', long = "clean")]
    pub clean: bool,

    /// 只列出任务名，一行一个（给 shell 补全用）
    #[arg(short = 'n', long = "names")]
    pub names: bool,

    /// 任务名、命令或其他位置参数
    #[arg(
        value_name = "ARGS",
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    pub args: Vec<String>,
}

/// 解析后的命令模式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    List,
    Names,
    Clean,
    Log {
        name: String,
        lines: String,
    },
    Follow {
        name: String,
    },
    Stop {
        name: String,
    },
    Kill {
        name: String,
    },
    Drop {
        name: String,
    },
    Restart(Option<String>),
    RestartAll,
    Start {
        name: String,
        cmd: String,
        temp: bool,
    },
}

#[derive(Debug)]
pub struct Cli {
    pub mode: Mode,
}

/// 解析命令行。帮助/版本与参数错误都以 clap::Error 返回，由调用方打印并决定退出码。
pub fn parse<I>(args: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = OsString>,
{
    let argv = std::iter::once(OsString::from("jb")).chain(args);
    Args::try_parse_from(argv)?.into_cli()
}

impl Args {
    fn into_cli(self) -> Result<Cli, clap::Error> {
        let Args {
            log,
            follow,
            stop,
            kill,
            restart,
            all,
            restart_all,
            temp,
            drop,
            clean,
            names,
            args,
        } = self;

        let mut active = 0u8;
        active += log.is_some() as u8;
        active += follow.is_some() as u8;
        active += stop.is_some() as u8;
        active += kill.is_some() as u8;
        active += (restart || restart_all) as u8;
        active += temp as u8;
        active += drop.is_some() as u8;
        active += clean as u8;
        active += names as u8;

        if active > 1 {
            return Err(usage_error("选项不能同时使用，一次只做一件事"));
        }
        if all && !(restart || restart_all) {
            return Err(usage_error("-a 只能与 -r 一起使用"));
        }

        let mode = if let Some(name) = log {
            if args.len() > 1 {
                return Err(usage_error("用法：jb -l <名字> [行数]"));
            }
            let lines = args.first().cloned().unwrap_or_else(|| "50".to_string());
            Mode::Log { name, lines }
        } else if let Some(name) = follow {
            if !args.is_empty() {
                return Err(usage_error("用法：jb -f <名字>"));
            }
            Mode::Follow { name }
        } else if let Some(name) = stop {
            if !args.is_empty() {
                return Err(usage_error("用法：jb -s <名字>"));
            }
            Mode::Stop { name }
        } else if let Some(name) = kill {
            if !args.is_empty() {
                return Err(usage_error("用法：jb -k <名字>"));
            }
            Mode::Kill { name }
        } else if let Some(name) = drop {
            if !args.is_empty() {
                return Err(usage_error("用法：jb -d <名字>"));
            }
            Mode::Drop { name }
        } else if restart || restart_all {
            if args.len() > 1 {
                return Err(usage_error("用法：jb -r [名字]"));
            }
            if all || restart_all {
                if !args.is_empty() {
                    return Err(usage_error("用法：jb -r -a"));
                }
                Mode::RestartAll
            } else {
                Mode::Restart(args.into_iter().next())
            }
        } else if temp {
            if args.len() < 2 {
                return Err(usage_error("用法：jb [-t] <名字> <命令...>"));
            }
            let name = args[0].clone();
            let cmd = args[1..].join(" ");
            Mode::Start {
                name,
                cmd,
                temp: true,
            }
        } else if clean {
            Mode::Clean
        } else if names {
            Mode::Names
        } else if args.is_empty() {
            Mode::List
        } else if args.len() < 2 {
            return Err(usage_error("用法：jb [-t] <名字> <命令...>"));
        } else {
            let name = args[0].clone();
            let cmd = args[1..].join(" ");
            Mode::Start {
                name,
                cmd,
                temp: false,
            }
        };

        Ok(Cli { mode })
    }
}

fn usage_error(message: impl Into<String>) -> clap::Error {
    clap::Error::raw(ErrorKind::ValueValidation, message.into())
        .with_cmd(&<Args as clap::CommandFactory>::command())
}
