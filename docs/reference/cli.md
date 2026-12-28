# 命令行参考

| 要做什么 | 命令 |
| --- | --- |
| 查看版本或部署状态 | [--version](#--version)、[status](#status) |
| 审查和安装 | [inspect](#inspect)、[install](#install)、[pin](#pin) |
| 管理服务权限和依赖 | [grant](#grant)、[revoke](#revoke)、[set-requires](#set-requires) |
| 控制运行 | [enable](#enable)、[disable](#disable)、[run](#run)、[stop](#stop) |
| 检查来源、替换和移除 | [outdated](#outdated)、[upgrade](#upgrade)、[recover](#recover)、[uninstall](#uninstall) |

## 调用方式

- **离线**：先停止该运行根的宿主，在 Shell 中运行 `tenon --root ROOT 命令`。下文省略这个前缀。所有带 `--root` 的命令都要取得独占锁。离线指没有其他宿主管理该根，不表示断网，也不表示不会启动模块。
- **在线**：在 `run` 的管理标准输入中逐行输入命令，不带 `tenon --root ROOT`。只接受 `status`、`enable`、`disable`、`grant`、`revoke`、`stop`。按空白分词，不解释 Shell 引号或变量。
- **参数**：按示例顺序填写，方括号表示可省略，不要输入括号。`ROOT` 是运行根，`DIR` 是包目录，`FILE` 是补充依赖文件。`PACKAGE`、`MODULE`、`SERVICE` 分别形如 `demo.calc`、`demo.calc.engine`、`demo.arithmetic`。`FP` 是已审阅的 `sha256-v1:` 加 64 位小写十六进制字符，不含 `fingerprint=`。

运行根的上级目录必须已存在。宿主可以创建末级目录；目录须属于运行用户且组和其他用户不可写。即使是查询也要检查运行根、配置和数据目录。除 `inspect` 和 `outdated` 外，离线命令可能初始化空部署记录或继续清理已退役的程序。

**退出码**：进程正常完成返回 0。顶层调用格式错误（如缺命令、`--version` 后还有参数）返回 2；打开运行根失败、未知子命令、子命令参数错误或执行失败返回 1，诊断写到标准错误。

**在线反馈**：命令成功后输出 `ok`（`stop` 直接停机）。命令格式或策略错误只报错，不结束宿主。文件系统故障可能让宿主退出；保存或发布策略失败时，宿主会停止。此时不能假定磁盘仍是旧状态，应先[核对现场](deployment.md#升级没有完成怎么办)。

**待验证升级**：离线 `status` 出现 `verifying` 时，除独立检查候选的 `inspect` 外，只能执行 `status`、`recover`、`run`。若 `run` 推迟验证，在线只允许 `status` 和 `stop`。

## --version

`tenon --version` 单独使用，输出 `tenon` 和宿主版本，不打开运行根。它不显示模块版本或协议版本。

## status

`status` · 离线或在线，不接受包名或模块名。

| 入口 | 输出与判读 |
| --- | --- |
| 离线 | 包版本、`integrity`、批准指纹、已记录的目录或 Git 来源；可能有 `legacy_extensions=true` 或 `verifying`。列出可用模块的启用意图、许可、补充依赖开关和有效需求。`source=manifest` 来自包，`source=deployment` 来自部署，`granted` 是消费许可；`waiting` 表示静态依赖受阻。 |
| 在线 | 隔离包，以及当前模块的状态、故障和最近关机结果 `shutdown`。用于判断进程是否 `Ready`，不会重新扫描整包或查询来源。 |

离线查询不联网，空根可以没有输出。即便有 `quarantined` 或 `waiting`，查询也可能成功；根锁冲突或无法重建部署等错误则会使查询失败。见[故障处置](deployment.md#升级没有完成怎么办)。

## inspect

```text
inspect DIR
inspect --git URL [--ref REF]
```

**离线**。检查清单、协议、入口和交付范围，输出包身份与版本、各模块的提供和消费声明、是否允许补充依赖，以及 `fingerprint=`。Git 另列来源、引用和实际提交。检查不安装、不运行包内代码，也不判断模块是否可信。

`DIR` 读取当前文件，路径不能以 `--` 开头。`--git` 读取提交，需系统 Git；`URL` 可为 HTTPS、SSH、本地仓库路径或 `file:///绝对路径`。`REF` 默认为 `HEAD`，也可为分支、标签或完整 40 位提交号。分支与标签重名时须写 `refs/heads/名称` 或 `refs/tags/名称`。来源不可达、引用有歧义、选中文件不合法或入口不可执行时失败。下列安装和替换命令使用同样的[来源规则](deployment.md#从-git-安装)。

## install

```text
install DIR --approve [--expected-fingerprint FP]
install --git URL [--ref REF] --approve --expected-fingerprint FP
```

**离线**。包 ID 必须未安装。`--approve` 是管理员对程序的批准，不是服务授权。本地目录省略指纹会得到 `unbound`；Git 必须绑定。成功后记录来源，为新增模块准备数据目录，默认停用、无授权，不执行模块程序。

重复安装、审批缺失、指纹不符或部署预检失败都不能发布候选。若要替换现有包，用 [upgrade](#upgrade)。

## pin

`pin PACKAGE --approve --expected-fingerprint FP` · **离线**。

只为已安装且 `unbound` 的包[补绑指纹](deployment.md#可选整包指纹)。核对整个已安装程序目录，不重新取来源、不运行程序。包不存在、已经绑定、指纹格式错误或内容不符时拒绝，不改写原审批。

## grant

```text
grant MODULE provide SERVICE
grant MODULE consume SERVICE
```

**离线或在线**。分别允许模块提供或消费一项服务。只能批准有效声明中的对应方向；模块不可用、方向有误或未声明服务时拒绝。可重复授权。授权不代替启用，不指定提供者，也不授予业务用户权限。

## revoke

```text
revoke MODULE provide SERVICE
revoke MODULE consume SERVICE
```

**离线或在线**。移除对应许可，不检查是否会中断必要依赖，不接受 `--cascade`。模块未知或方向有误时失败；原本没有该项许可时无须改动，命令也可成功。对已隔离包只能离线收权。

在线撤权使相关绑定失效，可能让消费者停止并等待，不主动中断此前已准入的请求。见[权限与隔离](deployment.md#权限与隔离)。

## set-requires

`set-requires MODULE FILE` · **离线**。

用受信 TOML 文件整份替换一个模块的补充依赖，不自动授权。非空列表要求该模块声明 `allow_additional_requires = true`。清空用 `additional_requires = []`，不能用空文件。删除或更改某项版本会撤回该项消费许可。

模块不可用、输入不可信、服务重复、版本非法或初始化帧超限时，校验失败，原列表和许可不变。文件格式及示例见[部署补充依赖](deployment.md#部署补充依赖)。

## enable

`enable MODULE` · **离线或在线**。

保存启用意图。离线不启动进程，会预检入口、配置、数据目录和初始化帧。在线会检查数据目录并安排调度，实际启动仍可能失败。未知模块、已隔离的模块或缺失的数据目录会使启用失败。

必要依赖不足不阻止保存意图，模块会等待。在线 `ok` 也不表示已启动，请用 [status](#status) 核对。

## disable

`disable MODULE [--cascade]` · **离线或在线**。

取消指定模块的启用意图，在线还会安排停止。模块未知时失败。默认拒绝新增必要依赖阻塞，在线还会检查运行中模块是否失去必要提供者。接受影响才加 `--cascade`：连带停止的消费者保留启用意图，不会被永久停用。隔离包中的模块可以离线停用。

## run

`run` · **离线启动，进入在线管理**。

按部署记录调度已启用模块，持有根锁直到退出。空部署也可运行。个别模块失败或等待不代表宿主已退出。管理输入每行最多 4096 字节（包括换行）；过长、读取失败或 EOF 会结束输入，**不会自动停机**。

有待验证升级时先尝试验证，成功后继续运行；目标隔离或静态依赖受阻时可推迟验证并限制管理。若实际验证超时或目标失败，宿主停止并报错，需修复后[恢复](#recover)。

## stop

`stop` · **仅在线**。

请求宿主有序停止并退出，不清除启用意图。它不是独立的 `tenon --root ROOT stop` 命令。管理输入关闭后可向宿主发送 `SIGINT` 或 `SIGTERM`；若正在验证升级，信号会中断验证并触发停机，不能视为验证成功。

## outdated

`outdated [PACKAGE]` · **离线**。

重取一个或全部包的已记录来源，比较候选交付指纹与当前程序目录。不会安装、更新来源记录或启动模块。无参数且没有安装包时成功，无输出。

| 结果 | 含义 |
| --- | --- |
| `changed` | 指纹不同，列出当前与候选声明，不代表新版本更高。 |
| `unchanged` | 交付内容相同，Git 提交仍可能不同。 |
| `untracked` | 没有记录来源，跳过比较，不算失败。 |
| `unavailable` | 该包检查失败，如来源不可达、候选 ID 变化或已装内容与批准值不符。其他包仍可有结果，整体返回非零。 |

指定不存在的包、存在待验证升级或部署记录损坏时，命令也会失败。详情见[检查来源与主动替换](deployment.md#检查来源与主动替换)。

## upgrade

```text
upgrade DIR --approve --compatible [--expected-fingerprint FP]
upgrade --git URL [--ref REF] --approve --compatible --expected-fingerprint FP
upgrade --tracked PACKAGE --approve --compatible --expected-fingerprint FP
```

**离线，可能启动验证实例**。`--compatible` 确认目标程序兼容现有存储，不触发自动迁移或回滚。仅用目录替换未绑定包时可省略目标指纹。版本可升、可降，也可同版替换。

- 显式指定目录或 Git 时，按候选清单的包 ID 选择已装包，成功替换后记录新来源。
- `--tracked` 要求有来源记录，重新取得候选并核对指定 ID 与批准值。正常包内容相同时输出 `unchanged`，不替换、不更新来源、不补绑指纹。不存在 `update` 别名。

审批不符、包未安装、被移除模块仍启用、补充声明冲突或依赖预检失败时拒绝切换。切换后验证原先启用的目标，完成后停机。**返回非零不等于已回退**，先用 `status` 区分切换前失败、待验证及后续清理问题。操作次序见[从旧版升级](deployment.md#从旧版升级)。

## recover

`recover` · **离线**。

对已切换的程序重新验证，不获取新包，也不恢复旧数据。没有待验证升级时，无须启动验证实例即可成功。存在待验证升级时，只调度目标及其依赖候选，目标同时就绪并通过最终检查后完成切换、回收旧程序并停机。

目标隔离、必要依赖受阻或运行验证未通过时，保留待验证记录并返回非零。修复环境后再试，不要通过手改记录强行确认。见[升级没有完成怎么办](deployment.md#升级没有完成怎么办)。

## uninstall

`uninstall PACKAGE [--cascade]` · **离线**。

移除整个包的程序和部署策略，不清除配置、缓存、模块数据或外部存储。包未知或旧程序路径不安全时拒绝。若卸载会让其他模块失去必要服务，默认也会拒绝；`--cascade` 表示接受这一后果，不会卸载消费者。若程序清理失败，卸载记录可能已生效，先查 `status`。
