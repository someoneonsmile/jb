
# 任务名动态补全：一律问 jb 自己，不在这里扫状态目录。
function __jb_names
    command jb list --names 2>/dev/null
end

function __jb_name_position
    # 当前在输入选项时不补任务名
    string match -q -- '-*' (commandline -ct); and return 1
    # 正在补选项参数（log -n <行数>）时不补任务名
    set -l prev (commandline -opc)[-1]
    contains -- $prev -n --lines; and return 1
    # --all 与任务名互斥
    set -l opc (commandline -opc)
    contains -- --all $opc; and return 1
    contains -- -a $opc; and return 1
    return 0
end

for cmd in stop kill restart rm log
    complete -c jb -f -n "__fish_jb_using_subcommand $cmd; and __jb_name_position" -a '(__jb_names)'
end
