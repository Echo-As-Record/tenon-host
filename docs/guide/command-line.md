# Tenon 命令行使用指南

用 `tenon` 管理一个实例，先看你在哪个终端：**在 Shell 里输入 `tenon` 加命令，在运行中的宿主控制台里直接输入命令。** 例如，想确认当前模块是否就绪，要在启动宿主的终端输入 `status`，而不是另开终端执行 `tenon status`。

还没安装宿主？先看[部署 Tenon](install.md)。需要查某个参数、退出码或错误处理规则？见[命令行参考](../reference/cli.md)。

## 查帮助，选实例

```bash
tenon --version
tenon help
tenon help install
tenon upgrade --help
```

`-h` 与 `--help` 等效。帮助和宿主版本查询不打开运行目录，实例正在运行时也可以查。`--version` 显示的是宿主版本，要查应用版本用 `status`。

Tenon 默认管理当前目录，不会向上查找。要在别处操作，先写 `--root`，再写命令。例如，下面两条命令查询的是同一个已停机实例：

```bash
tenon --root "$HOME/tenon-data" status
(cd "$HOME/tenon-data" && tenon status)
```

运行目录由宿主独占。安装、升级和卸载可直接在控制台进行；若要在 Shell 中操作同一运行根（包括 `tenon outdated`），先输入 `stop` 等宿主退出。下文把需要取得这把锁的 Shell 操作称为「离线」，它们仍然可以访问网络。

## 装一个包，启动两个模块

用仓库里的 [Pipe 示例](../../examples/pipe/package.toml) 练习。准备普通 Linux 用户、已安装的 `tenon` 和 `/usr/bin/python3`（3.11 或更高版本）。从 Tenon 源码仓库根目录开始，先保存包的绝对路径，再为练习创建独立运行目录：

```bash
PACKAGE_DIR="$PWD/examples/pipe"
mkdir -m 700 "$HOME/tenon-practice" && cd "$HOME/tenon-practice" && tenon init
```

如果目录已存在或初始化失败，先停下来核对路径。已有实例不用重复执行 `init`。新运行目录包含宿主标记 `tenon.toml`、部署记录和各类资源目录。

```bash
tenon install "$PACKAGE_DIR" --grant-all --enable
```

核对预览中的来源、指纹和许可，输入 `y` 确认，或直接回车取消。这个例子里有三种不同的名称：

| 对象 | 本例中的名称 | 什么时候用 |
| --- | --- | --- |
| 软件包 | `demo.pipe` | 整包检查更新、升级或卸载 |
| 模块 | `demo.pipe.source`、`demo.pipe.client` | 分别启用、停用、配置或授权 |
| 服务 | `demo.bytes` | 授权时指明允许提供或消费的能力 |

`--grant-all` 给这两个模块授予匹配的提供和消费许可。它只计算一次，但可能同时修改已有模块的许可，或间接连通原有模块。需要逐项控制时省略它，按[两端分别授权](services.md#两端分别授权)操作。这里是离线安装，`--enable` 只保存启用意图，安装时不会运行程序。

```bash
tenon status
tenon run
```

第一条应显示包的 `integrity=verified` 和两个模块的 `enabled=true`。第二条启动宿主并留在前台。现在在**同一终端**逐行输入：

```text
help
status
```

等两个模块都进入 `Ready`。在另一个 Shell 里执行 `cat "$HOME/tenon-practice/data/demo.pipe.client/received.txt"`，等待第一列显示 `2097152`。这表示客户端收到了 2 MiB 数据并核对过摘要。`enabled=true`、进程 `Ready`、业务操作成功，是三个不同的检查点。

## 在线调整模块和许可

等上面的传输完成，回到控制台撤回客户端的消费许可：

```text
revoke demo.pipe.client consume demo.bytes
status
```

客户端失去必要服务时先停止，再进入 `Waiting`。控制台的 `ok` 只表示命令已受理，若看到 `Stopping`，等一会再输入 `status`。这次等待的原因是客户端缺少 `demo.bytes` 的消费许可。用 `status --verbose` 对照双方的服务声明和许可，也能看到默认省略的正常关机结果 `Graceful`。

这个教学示例的提供者每次启动只响应一次下载。要再传一次，先在客户端等待期间停用提供者，等 `status` 显示它已 `Stopped`：

```text
disable demo.pipe.source
status
```

再恢复消费许可并启用提供者：

```text
grant demo.pipe.client consume demo.bytes
enable demo.pipe.source
status
```

提供者就绪后，客户端会重新启动。若仍在等待，检查提供者是否启用并就绪、两端是否都已获准、服务版本是否匹配。

这些启停和授权命令也能在停机后加 `tenon` 前缀执行。要[补充可选依赖](../reference/cli.md#set-requires)，则必须停机后用 `tenon set-requires MODULE FILE`，它不会代为授权。

## 不退出宿主更新程序

上面的示例传输结束后，可以在原控制台试下面两条命令，逐条等待结果：

```text
upgrade demo.pipe
restart demo.pipe.source --cascade
```

来源未变化时，第一条显示 `unchanged`，不重启任何模块。第二条会重启提供者；它是客户端唯一的必要提供者，所以这里明确允许客户端一起停止并在依赖恢复后启动。输入 `status` 核对状态。

若要从空宿主开始，也可以在仓库根目录执行 `tenon --root "$HOME/tenon-practice" run`（先确认这个练习根已初始化、没有运行中的宿主且未安装示例），然后在控制台输入 `install ./examples/pipe --grant-all --enable`。核对预览后按 `y` 确认。要移除练习包时输入 `uninstall demo.pipe`。控制台不展开 Shell 变量或引号。

更新有持久数据的应用前，先确认备份和存储兼容性。若替换期间其他包的消费者会暂时失去必要服务，交互式 [upgrade](../reference/cli.md#upgrade) 可以在原计划中确认中断范围，不必重取候选。新版若会让必要依赖一直无法满足，确认中断也不能切换。`restart` 仍须像上例那样显式加 `--cascade` 才能接受中断。

## 检查更新和升级

对有业务数据的实例，先暂停写入，等在途任务结束。然后在控制台输入：

```text
stop
```

回到 Shell，按部署要求完成[备份](../reference/deployment.md#备份与恢复边界)。下面前两条只查询，第三条才会尝试替换：

```bash
tenon outdated
tenon outdated demo.pipe
tenon upgrade demo.pipe
```

`upgrade` 会从记录的来源取候选，不必先执行 `outdated`。未改动示例文件时应显示 `unchanged`。即使版本号相同，只要交付内容改变，也会展示升级计划。

1. 核对候选指纹、服务变化和[沿用的许可](../reference/deployment.md#从旧版升级)。即使没有新增许可，也要检查预览中因版本匹配而新增的连接。
2. 若缺少必要许可，按提示逐项批准。若有多种授权方案，核对每个方案会连通哪些模块，输入编号选择，直接回车取消升级。
3. 等宿主重新检查依赖，再确认最终计划和存储兼容性。验证可能运行模块并修改数据。离线验证成功后宿主退出，需继续服务时再执行 `tenon run`。

如果升级失败，先用 `tenon status` 查看是否显示 `verifying`。若是，排除故障后用 `tenon recover` 重新验证已切换的程序。它不恢复旧版本或旧数据。详见[升级没有完成怎么办](../reference/deployment.md#升级没有完成怎么办)。

## 从 Git 安装和使用代理

如果软件包由 Git 交付，用下面的命令代替本地目录安装。先将 `URL` 设为可信仓库地址，仓库根应当包含包清单。以跟踪 `dev` 分支为例：

```bash
tenon inspect --git "${URL:?}" --ref dev
tenon install --git "$URL" --ref dev --enable
```

`inspect` 不执行包代码，也不是安装的必经步骤。可用标签或完整提交号代替分支。记录分支不代表后台自动更新；以后仍用 `tenon upgrade 包名` 主动更新。

- **自动化**：安装和升级在非交互环境中需要 `--yes`。要限定已审阅的交付内容，另加 `--expected-fingerprint "$FP"`，其中 `FP` 是完整的 `sha256-v1:…` 值。`--yes` 只确认当次计划。升级要补许可时另用 [`--grant` 或 `--grant-all`](../reference/cli.md#upgrade)，在线升级要接受临时中断时另加 `--cascade`。
- **代理**：Git 获取可以使用 Shell 的 HTTPS 代理。若模块在启动时也要下载依赖，用 `tenon run --inherit-proxy`。离线 `upgrade` 和 `recover` 在验证时也可加此选项。它对本次启动的所有模块生效，代理地址可能含凭据，先核对[传递范围](../reference/configuration.md#启动环境与缓存)。

## 卸载练习包

确认自己仍在练习目录、宿主已经停止，然后执行：

```bash
tenon uninstall demo.pipe
tenon status
```

只安装过这个包时，最后一条命令成功但没有输出。卸载会移除程序和部署策略，保留配置、缓存与模块数据。若停用或卸载会阻断其他模块的必要依赖，默认会被拒绝；确认能接受中断后才用 `--cascade`，它不会卸载依赖方。
