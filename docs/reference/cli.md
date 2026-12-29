# 命令行参考

第一次使用？先按[命令行使用指南](../guide/command-line.md)安装示例，练习在线部署和停机维护。

| 要做什么 | 命令 |
| --- | --- |
| 查看帮助和版本 | [help](#help)、[--version](#--version) |
| 初始化或查询部署 | [init](#init)、[status](#status) |
| 审查和安装 | [inspect](#inspect)、[install](#install) |
| 管理服务权限和依赖 | [grant](#grant)、[revoke](#revoke)、[set-requires](#set-requires) |
| 控制运行 | [enable](#enable)、[disable](#disable)、[restart](#restart)、[run](#run)、[stop](#stop) |
| 检查来源、替换和移除 | [outdated](#outdated)、[upgrade](#upgrade)、[recover](#recover)、[uninstall](#uninstall) |

## 调用方式

- **离线**：在 Shell 中运行 `tenon [--root ROOT] 命令`，下文省略前缀。默认使用当前目录，`--root ROOT` 指定其他运行根。操作运行根前先停止该根的宿主，连 `status` 也要取得独占锁。离线不表示断网或不会启动模块。
- **在线**：在 `run` 的控制台逐行输入命令，不带前缀。输入 `help` 查看当前可用的命令。按空白分词，不解释 Shell 引号或变量。相对来源路径以启动宿主时的工作目录为准，不一定是 `--root` 指向的目录。路径包含空白时请用离线命令。
- **参数**：按示例顺序填写，方括号表示可省略，不要输入括号。`ROOT` 是运行根，`DIR` 是包目录，`FILE` 是补充依赖文件。`PACKAGE`、`MODULE`、`SERVICE` 分别形如 `demo.calc`、`demo.calc.engine`、`demo.arithmetic`。`FP` 是已审阅的 `sha256-v1:` 加 64 位小写十六进制字符，不含 `fingerprint=`。

先用 [init](#init) 初始化运行根。其他管理命令不会代为初始化。`inspect`、`outdated` 不回收旧程序，离线 `status` 等命令则可能继续清理。

**退出码**：正常完成返回 0。顶层格式错误（如缺命令）、`help` 参数过多或 `init` 用法错误返回 2；打开运行根失败、未知命令或帮助主题、其他子命令参数错误、取消或执行失败返回 1，诊断写到标准错误。

**在线反馈**：命令成功后输出 `ok`（`stop` 直接停机）。命令格式或策略错误只报错，不结束宿主。文件系统故障可能让宿主退出；保存或发布策略失败时，宿主会停止。此时不能假定磁盘仍是旧状态，应先[核对现场](deployment.md#升级没有完成怎么办)。

**在线部署**：安装、升级、卸载和重启一次只处理一项。等待下载、确认、排空和验证时，仍可输入 `help`、`status`、`stop`，其他变更不排队。等待本次操作的结果再提交下一项；每条查询也有自己的 `ok`。`stop` 会结束宿主，不表示操作已完成。没有管理套接字，不能从另一个终端接入。

**待验证升级**：离线 `status` 出现 `verifying` 时，操作该运行根的命令限于 `inspect`、`status`、`recover`、`run`。若 `run` 推迟验证或在线升级验证失败，控制台只允许 `help`、`status`、`stop`。

## help

`tenon help [COMMAND]` · **无需运行根**。

| 在 Shell 中 | 查看内容 |
| --- | --- |
| `tenon help`、`tenon -h`、`tenon --help` | 命令总览，包括仅限控制台的 `restart` 和 `stop` |
| `tenon help COMMAND`、`tenon COMMAND -h`、`tenon COMMAND --help` | 指定命令的用法，例如 `tenon help install` 或 `tenon stop --help` |

所有帮助形式都可在 `tenon` 后加 `--root DIR`，例如 `tenon --root ./runtime help upgrade`。帮助忽略该路径，不打开或锁定运行根，无需先初始化或停机。直接运行 `tenon` 只显示用法，返回 2。

在 `run` 的控制台输入 `help [COMMAND]`，例如 `help disable`。只列出和解释当前可用的在线命令：通常为 `help`、`status`、`install`、`upgrade`、`uninstall`、`restart`、`enable`、`disable`、`grant`、`revoke`、`stop`；推迟验证时只有 `help`、`status`、`stop`。

## --version

`tenon --version` 单独使用，输出 `tenon` 和宿主版本，不打开运行根。它不显示模块版本或协议版本。

## init

`init` · **离线**。在空目录执行 `tenon init`，或用 `tenon --root ROOT init` 指定空目录或尚不存在的末级目录（上级须已存在）。运行根须属于运行用户，组和其他用户不可写。非空目录一律拒绝。

初始化创建[八个受管目录](../architecture/management.md#资源与持久化)、空部署记录 `state/deployment.json` 和宿主配置 `tenon.toml`。后者是必需的运行根标记，目前允许空文件。只放置标记不能代替初始化或修复损坏的部署。

## status

`status` · 离线或在线，不接受包名或模块名。

| 入口 | 输出与判读 |
| --- | --- |
| 离线 | 包版本、`integrity`、批准指纹、已记录的目录或 Git 来源；待验证时还有 `verifying`。列出可用模块的启用意图、许可、补充依赖开关和有效需求。`source=manifest` 来自包，`source=deployment` 来自部署，`granted` 是消费许可；`waiting` 表示静态依赖受阻。 |
| 在线 | 待验证升级、隔离包，以及当前模块的状态、故障和最近关机结果 `shutdown`。用于判断进程是否 `Ready`，不会重新扫描整包或查询来源。 |

离线查询不联网，已初始化但尚未装包时可以没有输出。即便有 `quarantined` 或 `waiting`，查询也可能成功；根锁冲突或无法重建部署等错误则会使查询失败。见[故障处置](deployment.md#升级没有完成怎么办)。

## inspect

```text
inspect DIR
inspect --git URL [--ref REF]
```

**离线**。检查清单、协议、入口和交付范围，输出包身份与版本、各模块的提供和消费声明、是否允许补充依赖，以及 `fingerprint=`。Git 另列来源、引用和实际提交。检查不安装、不运行包内代码，也不判断模块是否可信。

`DIR` 读取当前文件，路径不能以 `--` 开头。`--git` 读取提交，需系统 Git；`URL` 可为 HTTPS、SSH、本地仓库路径或 `file:///绝对路径`。`REF` 默认为 `HEAD`，也可为分支、标签或完整 40 位提交号。分支与标签重名时须写 `refs/heads/名称` 或 `refs/tags/名称`。来源不可达、引用有歧义、选中文件不合法或入口不可执行时失败。下列安装和替换命令使用同样的[来源规则](deployment.md#从-git-安装)。

## 安装与升级确认

先写来源，再写选项。批准程序不等于授予服务许可。**升级时，同一次批准还确认目标程序兼容现有存储**，不代表宿主会迁移或回滚数据。

- **交互**：标准输入、标准输出都是终端时，核对来源、版本、指纹、模块和权限变更后确认一次。只有 `y` 或 `yes`（不区分大小写）表示同意，直接回车取消。
- **自动化**：`--yes` 代替交互确认。标准输入或标准输出不是终端时必须指定，不能用管道输入 `yes`。

无论来源是目录还是 Git，宿主都会绑定本次快照的[整包指纹](deployment.md#整包指纹)。两种确认方式都可另加 `--expected-fingerprint FP` 限定已审阅的内容，不匹配则拒绝。指定指纹不能代替确认。

## install

```text
install DIR [--yes] [--expected-fingerprint FP] [--grant-all] [--enable]
install --git URL [--ref REF] [--yes] [--expected-fingerprint FP] [--grant-all] [--enable]
```

**离线或在线**。包 ID 必须未安装；替换已有包用 [upgrade](#upgrade)。按[确认规则](#安装与升级确认)安装后记录来源、准备数据目录。默认停用、无授权。以下两个选项仅用于新装，可分别使用；安装本身不执行包内脚本，在线启用后由当前宿主调度。

- `--grant-all`：一次性匹配不同模块间服务同名、版本兼容的所有有效声明（含可选和补充依赖）。至少一端须是新模块；另一端可以是新模块或已有模块，不论启用与否。两端分别获得普通的提供、消费许可，可用 [revoke](#revoke) 撤回。**许可按模块、服务和方向生效，并非点对点**；留意预览中 `additional match` 提示的已有模块间可能新增的连接。不保留通配规则，也不授予业务权限。
- `--enable`：保存本包全部新模块的启用意图，不启用已有模块。离线安装等下次 [run](#run) 调度，在线安装则立即安排启动。`ok` 不表示已就绪，缺少必要依赖时会等待。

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

## restart

`restart MODULE [--cascade]` · **仅在线**。只对已启用且未隔离的模块生效。停止新调用，限时排空，确认旧实例回收后安排重新启动。新实例重读部署配置，不重装程序，不改变启用意图、授权或数据。依赖不足时会等待；用 `status` 确认是否 `Ready`。

若其他运行中的模块会失去必要服务，默认拒绝。`--cascade` 允许这些消费者也暂时停止，依赖恢复后自动调度。仍有其他合格且就绪的提供者时，不必因此停止消费者。

## run

`run [--inherit-proxy]` · **离线启动，进入在线管理**。

`--inherit-proxy` 只给本次命令启动的所有模块传递[白名单内的代理变量](configuration.md#启动环境与缓存)，包括升级验证时启动的模块。离线 `upgrade`、`recover` 的同名选项含义相同，不影响 Git。

按部署记录调度已启用模块，持有根锁直到退出。空部署也可运行。个别模块失败或等待不代表宿主已退出。管理输入每行最多 4096 字节（包括换行）；过长、读取失败或 EOF 会结束输入，**不会自动停机**。

有待验证升级时先尝试验证，成功后继续运行；目标隔离或静态依赖受阻时可推迟验证并限制管理。若启动宿主时实际验证超时或目标失败，宿主停止并报错，需修复后[恢复](#recover)。

## stop

`stop` · **仅在线**。

请求宿主有序停止并退出，不清除启用意图。它不是独立的 `tenon --root ROOT stop` 命令。管理输入关闭后可向宿主发送 `SIGINT` 或 `SIGTERM`；若正在验证升级，信号会中断验证并触发停机，不能视为验证成功。

## outdated

`outdated [PACKAGE]` · **离线**。

重取一个或全部包的已记录来源，比较候选交付指纹与当前程序目录。不会安装、更新来源记录或启动模块。不指定包且标准输出是终端时显示汇总表和变更包数；指定包、使用管道或重定向输出时保留逐包明细。

| 结果 | 含义 |
| --- | --- |
| `changed` | 指纹不同，明细中列出当前与候选声明，不代表新版本更高。 |
| `unchanged` | 交付内容相同，Git 提交仍可能不同。 |
| `untracked` | 没有记录来源，跳过比较，不算失败。 |
| `unavailable` | 该包检查失败，如来源不可达、候选 ID 变化或已装内容与批准值不符。其他包仍可有结果，整体返回非零。 |

指定不存在的包、存在待验证升级或部署记录损坏时，命令也会失败。详情见[检查来源与主动替换](deployment.md#检查来源与主动替换)。

## upgrade

```text
upgrade PACKAGE [--yes] [--expected-fingerprint FP] [--inherit-proxy]
upgrade DIR [--yes] [--expected-fingerprint FP] [--inherit-proxy]
upgrade --git URL [--ref REF] [--yes] [--expected-fingerprint FP] [--inherit-proxy]
```

**离线或在线**。上方语法为离线用法。控制台中来源、`--yes` 和 `--expected-fingerprint` 相同，但沿用当前 `run` 的代理策略，不接受 `--inherit-proxy`；可另加 `--cascade` 接受临时依赖中断。

升版、降版和同版替换都要[确认程序和存储兼容性](#安装与升级确认)。离线升级需要给验证实例传递[代理变量](#run)时，在命令末尾加 `--inherit-proxy`。

- `upgrade PACKAGE` 从记录的来源重新取得候选并核对指定包 ID。正常包内容相同时输出 `unchanged`，不替换、不更新来源。没有来源记录时须显式指定候选。
- 显式指定目录或 Git 时，按候选清单的包 ID 选择已装包，成功替换后记录新来源。若目录名像包 ID，写 `upgrade ./demo.calc`；`upgrade demo.calc` 使用已记录来源。

审批不符、包未安装、被移除模块仍启用、补充声明冲突或依赖预检失败时拒绝切换。离线切换后验证原先启用的目标，完成后停机。**返回非零不等于已回退**，先用 `status` 区分切换前失败、待验证及后续清理问题。操作次序见[从旧版升级](deployment.md#从旧版升级)。

在线升级以**包**为单位。准备候选、等待确认时旧版继续服务。确认后先排空并回收旧实例，再切换和验证；不会同时启动同一模块的两个版本。包外消费者若将失去必要服务，默认拒绝。`--cascade` 不会绕过新版静态依赖检查。更新期间目标可能不可用，在途调用不保证完成，宿主不自动重放。

验证成功后继续运行。新版启动失败或验证超时，宿主暂停目标，保留新旧程序及待验证记录，无关模块继续运行。此时 `status` 显示 `pending verification`。检查现场后用 `stop` 停机，修复并离线执行 [recover](#recover)，不要假定数据已回退。无法确认旧实例回收时不启动新版，先核对进程和存储。

## recover

`recover [--inherit-proxy]` · **离线**。代理选项见 [run](#run)。

对已切换的程序重新验证，不获取新包，也不恢复旧数据。没有待验证升级时，无须启动验证实例即可成功。存在待验证升级时，只调度目标及其依赖候选，目标同时就绪并通过最终检查后完成切换、回收旧程序并停机。

目标隔离、必要依赖受阻或运行验证未通过时，保留待验证记录并返回非零。修复环境后再试，不要通过手改记录强行确认。见[升级没有完成怎么办](deployment.md#升级没有完成怎么办)。

## uninstall

`uninstall PACKAGE [--cascade]` · **离线或在线**。在线时先排空并回收包内实例。

移除整个包的程序和部署策略，不清除配置、缓存、模块数据或外部存储。包未知或旧程序路径不安全时拒绝。若卸载会让其他模块失去必要服务，默认也会拒绝；`--cascade` 表示接受这一后果，不会卸载消费者。若程序清理失败，卸载记录可能已生效，先查 `status`。
