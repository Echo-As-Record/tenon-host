# 部署 Tenon

部署一个 Tenon 应用需要两样东西：负责运行模块的宿主程序 `tenon`，以及保存这个应用的软件包、配置和数据的运行目录。初始化运行目录后就能启动空宿主。要让它执行具体任务，还需要安装并启用模块。

下面先在 Linux 上安装宿主，再用仓库自带的两个模块验证部署。已有应用软件包的读者可以跳过示例，直接按[部署与管理](../reference/deployment.md)安装自己的包。

## 从源码安装宿主

使用普通用户，准备 Git、rustup 和 C 链接器。仓库指定了 Rust 工具链，首次构建需要下载工具链和依赖。以下命令使用 Bash：

```bash
git clone --branch dev https://github.com/eupho-project/tenon-host.git
cd tenon-host
cargo install --locked --path .
command -v tenon
tenon --version
```

`--path .` 指定源码目录。Cargo 默认把程序安装在 `~/.cargo/bin/tenon`。如果安装成功但找不到命令，请核对 Cargo 最后输出的安装路径，将对应的 `bin` 目录加入 `PATH`。例如，使用默认安装位置时，可在当前终端执行 `export PATH="$HOME/.cargo/bin:$PATH"`。

安装后可用 `tenon --help` 查看命令总览，用 `tenon help init` 查看初始化要求。[查看帮助](../reference/cli.md#help)不需要运行目录。

`dev` 会继续更新。需要在另一台机器复现同一部署时，用 `git rev-parse HEAD` 记录完整提交号，安装前检出该提交。`--locked` 固定的是依赖版本，不会固定分支。

## 选择运行目录

在可信的本地文件系统上选择一个独立目录。目录归运行用户所有，组和其他用户不可写。不要放在源码目录、临时目录或软件包内。首次启动前确认路径没有指向其他部署。

`tenon` 默认使用当前目录。以下示例留在仓库中，用 `--root` 指向独立的运行目录。新部署只需初始化一次，目录须为空或尚不存在（上级目录须已存在）：

```bash
ROOT="$HOME/tenon-data"
tenon --root "$ROOT" init && tenon --root "$ROOT" run
```

已有部署不要重新初始化。若只缺少 `tenon.toml`，停机后核对运行目录和备份，确认部署记录及数据完整，再由运行用户手动创建空的 `tenon.toml`（建议权限 `0600`）。不要覆盖已有文件。

宿主在前台运行。在**同一终端**逐行输入：

```text
help
status
stop
```

`help` 列出当前可用的控制台命令。空宿主执行 `status` 只输出 `ok`。`stop` 让宿主退出，回到 Bash。一次只能有一个宿主管理同一运行目录；可以在原终端[在线安装和升级](command-line.md#不退出宿主更新程序)，从 Bash 执行离线操作则先停止宿主。重新打开终端后要重新设置 `ROOT`，始终指向同一目录。

## 用示例验证模块协作

这一步可选。示例使用 `/usr/bin/python3`（3.11 或更高版本），无需安装 Python SDK。请在刚才克隆的仓库根目录中操作，并为示例单独创建运行目录，避免把演示模块装入正式应用。

```bash
DEMO=$(mktemp -d)
tenon --root "${DEMO:?}" init
tenon --root "$DEMO" install ./examples/pipe --grant-all --enable
```

核对[包清单](../../examples/pipe/package.toml)、[入口程序](../../examples/pipe/transfer.py)和预览。这个空部署中应只有两个新模块和 `demo.bytes` 的提供、消费许可。输入 `y` 确认安装，直接回车取消。

`--grant-all` 也可能给**已安装的模块**授权，实际部署应[检查影响范围](../reference/cli.md#install)或[逐项授权](services.md#两端分别授权)。`--enable` 保存启用意图。安装不执行模块代码，接下来启动宿主：

```bash
tenon --root "$DEMO" run
```

在管理终端输入 `status`，确认两个模块都进入 `Ready`。客户端会向提供者请求 2 MiB 测试数据，校验长度和摘要后写入结果。等待传输完成，输入 `stop`，再回到 Bash 读取结果：

```bash
cat "$DEMO/data/demo.pipe.client/received.txt"
```

第一列应为 `2097152`。如果文件还没出现，用 `tenon --root "$DEMO" run` 重新启动并检查模块状态。启用意图和许可会保留，无需重新安装。

示例包的程序目录是只读的。验证结束并停止示例宿主后，先执行 `tenon --root "${DEMO:?}" uninstall demo.pipe` 卸载示例包，再核对并清理本次 `DEMO` 临时目录。保留实际部署用的 `ROOT`。

## 让宿主在后台运行

在使用 systemd 的 Linux 上，可以让用户服务管理宿主。先在前台完成实际应用的[安装与授权](../reference/deployment.md#权限与隔离)，验证一次业务操作，再输入 `stop`。下面的服务使用 `~/tenon-data`，不会启动上面的临时示例。

将以下内容保存到 `~/.config/systemd/user/tenon.service`。如果已有同名服务，先核对它管理的实例。`%h` 表示用户主目录；若 `command -v tenon` 显示其他安装位置，请相应更改 `ExecStart`。

```ini
[Unit]
Description=Tenon Host

[Service]
Type=simple
ExecStart=%h/.cargo/bin/tenon --root %h/tenon-data run
KillMode=mixed

[Install]
WantedBy=default.target
```

```bash
systemctl --user daemon-reload
systemctl --user enable --now tenon.service
systemctl --user status tenon.service
```

`enable` 让服务随用户管理器启动。若要求未登录时也运行，需由管理员确认该用户的登录会话策略。`active` 只说明宿主进程在运行，还要通过应用自身的接口确认模块能完成工作。

后台服务没有交互式控制台。查看宿主日志用 `journalctl --user -u tenon.service`。维护前执行 `systemctl --user stop tenon.service`，确认旧进程全部退出后再做离线操作；完成后执行 `systemctl --user start tenon.service`。不要同时在终端对同一目录执行 `run`。

## 后续维护

- [命令行使用指南](command-line.md)：用独立练习实例区分 Shell 和控制台，练习启停、授权和升级。
- [部署与管理](../reference/deployment.md)：安装本地或 Git 软件包、授权、升级、备份和恢复。
- [配置与资源](../reference/configuration.md)：设置模块参数，区分持久数据和可重建缓存。
- [命令行参考](../reference/cli.md)：查阅在线和离线命令的参数、输出及失败原因。
