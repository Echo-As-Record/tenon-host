# 部署与管理

Tenon 按包安装和替换程序，按模块启用和授权。首次安装宿主或配置后台运行，请先看[部署 Tenon](../guide/install.md)。本文以[计算器](../guide/services.md)为例，说明如何管理已部署的应用。要查命令的参数顺序、适用场合和失败结果，见[命令行参考](cli.md)。

## 交付与升级

- **新装**：检查[本地成品](#准备成品)或 [Git 快照](#从-git-安装)，核对[整包指纹](#可选整包指纹)，安装后再[授权和启用](#权限与隔离)。
- **替换**：先[备份并验证恢复路径](#备份与恢复边界)，再[指定候选包](#从旧版升级)或[从已记录的来源更新](#检查来源与主动替换)。旧包带有 `modules.extensions` 时，先看[迁移说明](#退出旧扩展表)。
- **中断**：先确认没有旧进程写入，再看离线 `status`。若出现 `verifying` 或 `quarantined`，按[故障状态](#升级没有完成怎么办)处理，不要直接重装。

下文示例使用 Bash，假定 `tenon` 是可信的宿主程序，`ROOT` 是本次部署的运行根路径。所有带 `--root` 的命令都独占运行根，连 `inspect` 和 `status` 也不例外。`run` 期间只在原管理终端输入命令，不要再开一个进程操作同一根。

## 准备成品

在包根放一份 `package.toml`。已有独立成品目录时，可省略 `files` 交付整个目录。直接从本地工作树交付时，用清单中的 [`files` 白名单](package.md#本地目录的交付范围)选出入口、必要库、资源和许可证。例如[计算器](../guide/services.md#准备交付目录)列出两个入口、SDK 和许可证，加上清单共五个文件。根目录另放的开发笔记不会被安装或计入指纹；若选中整个子目录，务必检查其中是否有私有配置或用户数据。

例如 `files = ["run", "src/", "contracts/ui/"]` 会递归交付两个目录中的所有普通文件，根清单自动随包交付。目录里新增文件不需要逐项登记。当前不支持通配符或排除规则：即使 `.gitignore` 忽略了 `src/__pycache__/`，本地安装仍会选中其中的文件；Git 来源只读取指定提交。请核对实际交付的那份快照，不要直接复用另一来源的指纹。

实际入口须是包内可执行的普通文件。脚本要有可用的解释器，作者需说明操作系统、运行时和硬件要求。宿主安装时不执行包内代码，不提供 `prepare` 钩子，也不代为安装依赖。入口在启动时可使用[模块自己的缓存目录](configuration.md#资源与持久化)。

用普通用户在可信的 Linux 本地文件系统上部署。运行根与源目录分开，上级路径由管理员控制，运行根属于当前用户且组和其他用户不可写。每个运行根中，同一包只有一份程序生效。多个根不会互相发现，端口、设备和外部存储要另行隔离。

例如，从计算器练习的 `calc` 目录安装到一个新根。检查输出后先审阅文件与服务声明，再输入 `fingerprint=` 后的完整值：

```bash
tenon --root "${ROOT:?}" inspect ./calc
read -r -p '已核对的整包指纹：' FP
tenon --root "$ROOT" install ./calc --approve --expected-fingerprint "${FP:?}"
tenon --root "$ROOT" status
```

预期看到 `demo.calc` 的 `integrity=verified`，两个模块都为 `enabled=false`。接下来按[两端分别授权](../guide/services.md#两端分别授权)的例子操作，使用这里的运行根，不要重复安装。

## 从 Git 安装

把 `URL` 设为可信的 `https://`、`ssh://git@host/path` 仓库地址、本地仓库目录或 `file:///绝对路径`，不要使用网页的 `tree` 链接。对本地目录，不加 `--git` 时读取当前文件，加上后只读已提交内容。

管理机需要系统 Git。SSH 可用 SSH Agent 和预先信任的主机密钥。URL 会写入部署记录，不得放入密码、令牌、查询串或片段。获取时不提示输入凭据，不读取用户 Git URL 重写或凭据助手，可显式传递 HTTPS 代理环境变量。

```bash
tenon --root "$ROOT" inspect --git "$URL" --ref dev
# 独立核对提交、实际文件、代码来源和服务权限，手动输入批准的整包指纹。
read -r -p '批准的 sha256-v1 指纹：' FP
tenon --root "$ROOT" install --git "$URL" --ref dev --approve --expected-fingerprint "${FP:?}"
tenon --root "$ROOT" status
```

`--ref` 省略时使用远端 `HEAD`，也可指定分支、标签或完整的 40 位提交号。分支与标签同名时明确写 `refs/heads/dev` 或 `refs/tags/dev`。需要固定源码而不只是交付字节时，安装时指定检查所得的完整提交号。Git 安装和显式 `upgrade --git URL [--ref REF]` 均强制核对指纹，后者仍须加 `--approve --compatible`。安装不启用模块，启用和授权方式与目录包相同。

Git 仓库根须直接提供清单和可执行入口；按 `files` 选择 Git 原始文件，不检出 `.git`、不执行源码提供的安装逻辑、不展开子模块或 LFS。选中链接或子模块将失败。程序运行不依赖原仓库继续可用。请先看[来源记录与信任边界](../architecture/management.md#git-来源与快照)。

## 分清检查、批准和启用

| 操作 | 能确认什么 | 不能确认什么 |
| --- | --- | --- |
| `inspect DIR` | 清单、入口、声明与本次成品指纹 | 程序可信、已安装或业务可用 |
| `install DIR --approve --expected-fingerprint SHA` | 管理员批准并绑定已审阅的整包内容 | 模块已启动或获得服务许可 |
| `grant MODULE provide SERVICE` / `grant MODULE consume SERVICE` | 分别允许提供和消费已声明的服务 | 存在可用提供者、用户已授权 |
| `enable MODULE` | 希望模块运行 | 依赖已满足、进程已就绪 |
| `run` 后输入 `status` | 当前模块状态、故障及上次关机结果 | 业务调用已经成功 |

表中省略 `tenon --root ROOT`。`MODULE` 是三段完整身份，`SERVICE` 是两段服务名。离线 `status` 显示保存的策略和静态依赖，不显示运行中的进程。

## 可选整包指纹

`--approve` 表示你信任程序。`--expected-fingerprint` 进一步要求暂存副本与已审阅的内容一致。新装本地目录包或用目录替换未绑定的包时可以省略指纹；**Git 交付、`upgrade --tracked` 和替换已绑定的包都必须给出目标指纹**。同版替换和降版也不例外。

批准值是 `sha256-v1:` 加 64 位小写十六进制字符，不含 `fingerprint=`。清单按原始字节参与计算，哪怕只调换 `files` 的顺序也会改变指纹。安装后校验覆盖整个程序目录，放入额外的笔记也会造成不一致。指纹不证明发布者身份，也不覆盖运行配置、外部解释器或包外模型。不要把安装时临时重算的值当作先前批准。

离线 `status` 显示 `integrity=unbound` 时，原安装没有绑定内容。先[备份](#备份与恢复边界)，从独立留存、已审阅的同一份成品取得指纹，再补绑。例如，为之前未绑定的 `demo.calc` 执行：

```bash
read -r -p '已批准的原包指纹：' APPROVED
tenon --root "$ROOT" pin demo.calc --approve --expected-fingerprint "${APPROVED:?}"
tenon --root "$ROOT" status
```

`pin` 不启动模块，也不改变版本、数据、启用意图或授权。核对不符时不会绑定；已经绑定后不能用它改写批准值。无法确认旧内容时，改用经过审阅的新包升级。

## 权限与隔离

只安装管理员主动信任的程序。进程边界有助于隔离崩溃，不是沙箱。同一系统用户下的模块可能读到彼此的文件。不要把秘密写进包、命令行或普通日志，也不要把模块输出接到管理标准输入。

以计算器为例，先允许引擎提供服务、客户端消费服务，再分别启用。单独批准软件包不会授予任何服务权限。

```bash
tenon --root "$ROOT" grant demo.calc.engine provide demo.arithmetic
tenon --root "$ROOT" grant demo.calc.client consume demo.arithmetic
tenon --root "$ROOT" enable demo.calc.engine
tenon --root "$ROOT" enable demo.calc.client
tenon --root "$ROOT" run
```

在原终端逐行输入 `status`、`enable`、`disable`、`grant`、`revoke` 或 `stop`。若客户端停在 `Waiting`，核对服务名、版本、双方许可及提供者是否就绪。双方都 `Ready` 后还要[检查实际结果](../guide/services.md#两端分别授权)。状态的含义见[服务与生命周期](runtime.md#状态与迁移)。用户身份和业务对象的访问权仍由业务服务检查。

- **停用**默认拒绝破坏必要依赖。明确接受影响时使用 `disable MODULE --cascade`。连带停止的消费者保留启用意图，条件恢复后可以重新启动。
- **撤权**把 `grant` 换为 `revoke`，不需要 `--cascade`。失去最后一个必要提供者的消费者会停止并等待。已准入的请求可能继续，撤权不会追回已交付的内容。可按[撤回许可再恢复](../guide/services.md#撤回许可再恢复)验证。

## 部署补充依赖

例如，通用网关在交付时还不知道将来要用哪些服务。作者可在[模块声明](package.md#软件包描述格式)中允许管理员补充可选依赖：

```toml
manifest_version = 1

[package]
namespace = "demo"
id = "gateway"
version = "1.0.0"

[[modules]]
id = "main"
version = "1.0.0"
protocol = "1.0"
command = ["./worker"]
allow_additional_requires = true
```

管理员另备 `gateway-requires.toml`，不要写进包清单或业务配置。文件必须是当前用户拥有、组和其他用户不可写的单链接普通文件，不超过 1 MiB。以下是完整内容：

```toml
[[additional_requires]]
service = "demo.notes"
version = "1.1"
```

假设 `demo.gateway.main` 和 `demo.notes.main` 已安装，后者声明提供兼容的 `demo.notes`。停止宿主、完成待验证升级后，先导入列表，再分别授权：

```bash
tenon --root ./runtime set-requires demo.gateway.main ./gateway-requires.toml
tenon --root ./runtime status
tenon --root ./runtime grant demo.gateway.main consume demo.notes
tenon --root ./runtime grant demo.notes.main provide demo.notes
tenon --root ./runtime enable demo.gateway.main
tenon --root ./runtime enable demo.notes.main
tenon --root ./runtime run
```

- `set-requires` **整份替换一个模块的补充列表**。只保存校验过的内容，修改或删除输入文件不会改变部署。清空要明确写 `additional_requires = []`，不要求模块允许补充；空文件无效。
- 每项只接受字符串 `service` 和 `version`，不接受 `optional`、`provider`、授权或通配符。与固有项同名、列表内重名、版本非法或初始化消息过大时，校验失败，原策略不变。
- 离线 `status` 用 `source=manifest` 和 `source=deployment` 区分来源。新增项总是可选的，导入后仍需授权。`granted=true` 不保证提供者就绪。在线紧急收权用 `revoke MODULE consume SERVICE`。
- 删除或更改补充项的版本会撤回该项消费许可，重新添加也须重新批准。其他服务和消费者不受影响。若新版不再允许补充，或把同名服务写进清单，先在旧版移除冲突项，否则升级会被拒绝。

## 备份与恢复边界

1. 在首次绑定、升级、迁移旧包或更换宿主前，停止业务写入，在控制台输入 `stop`，等待宿主和全部后代退出。异常退出释放根锁，**不代表旧写者已经退出**。外部监管器应确认整个进程集合已退出；无法确认时禁止自动重启。
2. 核对数据挂载和存储身份，成套备份宿主版本对应的程序、管理记录（含审批和授权）、配置、模块数据及外部存储。缓存必须可重建，临时目录不能用作恢复依据。旧数据目录丢失时先查挂载和备份，不要创建空目录代替。
3. 在隔离环境验证目标程序能读取存量数据，也验证备份能还原。避免测试实例连接生产存储或触发真实任务。**验证升级会执行模块代码，可能产生新写入。** 降版只替换程序，不恢复数据。

管理记录的格式号仍为 1，旧宿主也可能拒绝新的来源、指纹、补充依赖或清单字段。退回旧宿主时要恢复与之匹配的整套备份，先核对并处置备份之后的写入。不要删除字段、手改授权或只替换二进制。

## 退出旧扩展表

新交付不接受 `modules.extensions`，即便使用 `--approve` 或复制已经安装的旧包也不行。离线 `status` 显示 `legacy_extensions=true`，表示宿主按现有记录识别到了旧声明。宿主不转发这些内容。不要直接删字段：业务可能仍依赖它，改动还会破坏原指纹。

先停写并备份，尽量在原宿主完成待验证升级。若切换时仍有待验证记录，按已记录的程序[恢复验证](#升级没有完成怎么办)，不要重新暂存。隔离包先恢复完整性。随后按包选择：

- **保留功能**：验证新消费者、提供者和工具链，改由服务契约表达业务能力。用同一包 ID、不含旧表的新包执行正常升级，重新审查补充依赖和权限。
- **退役功能**：核对依赖影响、业务任务和私有数据保留要求后，按原包 ID [卸载](#卸载)。

最后检查 `status` 不再出现旧标记，验证业务功能，按备份策略保留恢复材料。

## 从旧版升级

替换同一包 ID 的程序时，升版、同版替换和降版都用 `upgrade`。例如把 `1.2.0` 换成另一份 `1.2.0` 或换回 `1.1.0`，都要重新审阅候选包。先完成[停写和备份](#备份与恢复边界)，再停用将被移除的模块，以及会因权限变化而失去必要服务的消费者。

假设 `TENON`、`ROOT`、`NEW_PACKAGE` 分别是可信二进制、隔离运行根和新成品的绝对路径，下面的命令在 Bash 里运行。

```bash
"${TENON:?}" --root "${ROOT:?}" inspect "${NEW_PACKAGE:?}"
```

核对新清单、权限变化和数据兼容性后，手动填入**新包**的批准值。`--compatible` 是管理员对存储兼容性的确认，不是自动迁移开关。

```bash
read -r -p '已核对的新包指纹：' NEW_FP
"$TENON" --root "$ROOT" upgrade "$NEW_PACKAGE" --approve --compatible \
  --expected-fingerprint "${NEW_FP:?}"
"$TENON" --root "$ROOT" status
```

同一模块通常保留启用意图，只有未变的服务声明可以沿用原许可。提供版本集合变化，或消费版本、可选性变化，都要重新授权。新模块默认停用且没有授权。

切换后，宿主会启动升级包中保持启用的模块及其依赖候选，验证目标同时 `Ready` 后停止。若没有启用的目标，就没有运行验证可供判断。成功不等于宿主持续运行。重新核对声明、服务许可和启用意图，再 `run` 并做一次实际业务调用。

## 检查来源与主动替换

`outdated` 检查所有包，也可以只给一个两段 Package ID。它和 `upgrade` 都要求宿主已停止并取得根锁，不能作为运行中实例的在线探针。可先在隔离根验证候选，实际切换前再确认数据兼容性和备份。

```bash
tenon --root "$ROOT" outdated
tenon --root "$ROOT" outdated demo.calc
# 对照当前和候选服务声明，核对来源、目标代码、指纹和数据兼容性。
read -r -p '批准的目标指纹：' NEXT_FP
tenon --root "$ROOT" upgrade --tracked demo.calc --approve --compatible \
  --expected-fingerprint "${NEXT_FP:?}"
tenon --root "$ROOT" status
```

- `changed` 表示交付指纹不同，不代表版本更高或已获准；列出当前和候选声明。`unchanged` 表示同一交付内容，即使 Git 提交变化也不替换程序，不改安装记录。`untracked` 表示旧记录没有来源，不能从原安装目录猜测。无法获取、身份不符或已装指纹异常时报告失败并返回非零，不能把它当成“无需更新”。
- `upgrade --tracked` 使用记录的 Git URL 和引用，或本地目录的绝对路径。它会重新取得快照、匹配指定包 ID 与批准指纹，不能省略审批或兼容确认。引用在检查后漂移到不同交付内容时必须重新审阅。未绑定的目录包在内容不变时不会自动获得绑定，补绑仍用 `pin`。
- 如要换来源，用明确的 `upgrade DIR` 或 `upgrade --git URL [--ref REF]` 并带上审批、兼容及目标指纹。这两种操作以候选清单的 ID 选择被替换包；请先检查，不能把改名当作旧包的升级。指定固定提交的来源不会自动转为跟踪分支。没有后台更新进程或 `update` 别名。

## 升级没有完成怎么办

先停止写入并确认旧进程全部退出，保留故障现场和新增数据。持久化或清理失败时，命令返回非零也可能已经切换。不要凭目录名猜测哪份程序生效。查看 `tenon --root "$ROOT" status` 的输出，不能只看退出码。

| 离线输出 | 含义与处理 |
| --- | --- |
| `verifying PACKAGE from VERSION` | 已切换，验证待完成（`pending`）。保留新旧程序，核对启动入口、配置、依赖及业务存储。修复后用 `recover` 重验。 |
| `integrity=quarantined` | 已绑定的程序未通过检查，整包不参与启动。查明原因，恢复与原批准值一致的成品。不要批准故障后观察到的内容。 |
| `integrity=verified` | 本次内容核对一致，不表示已获授权、已经就绪或升级验证完成。 |
| `integrity=unbound` | 没有绑定内容审批。先独立核对，再决定是否[补绑](#可选整包指纹)。 |
| `waiting` | 已启用的模块缺少可行的必要提供者。检查版本、双方许可、启用意图，以及依赖包是否被隔离。 |

**有待验证升级**时，不能用新安装、撤权或再次升级绕过验证。目标隔离或必要依赖受阻时，`recover` 拒绝确认；`run` 可让无关模块运行，此时控制台只接受 `status` 和 `stop`。修复后，停止宿主再执行：

```bash
tenon --root "$ROOT" recover
tenon --root "$ROOT" status
```

确认 `verifying` 消失且包状态符合预期，再启动并检查业务。无法修复时，按[备份与恢复边界](#备份与恢复边界)在隔离位置恢复，不自动回退。

**没有待验证升级**时，可以离线停用、撤权、卸载隔离包，或用重新批准的同身份包替换。无法核对旧契约时不继承启用意图、授权或补充依赖，需复核后逐项恢复。原程序目录若已被链接或非目录替代，先人工核对并恢复安全的目录，再升级或卸载。

## 卸载

停止宿主，用 `tenon --root "$ROOT" uninstall demo.calc` 移除整个包。默认拒绝使其他模块失去必要依赖的卸载；确认接受影响后才加 `--cascade`。卸载不清除配置、缓存、模块数据或外部数据库。重装可复用保留的数据目录，但不继承旧审批、补充依赖、授权或启用意图。
