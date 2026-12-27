# 交付与升级

Tenon 从本地目录或指定的 Git 提交安装软件包，按模块启用和授权。这里说明作者交付什么、管理员怎样核对，以及日后更新时如何保护数据。第一次操作可先在新目录中完成[计算器实战](services.md)。

## 准备成品

包根放一份 `package.toml`。已有独立成品目录时，可省略 `files` 交付整个目录。直接从本地工作树交付时，用清单中的 [`files` 白名单](../architecture/model.md#本地目录的交付范围)选出入口、必要库、资源和许可证。例如[计算器](services.md#准备交付目录)列出两个入口、SDK 和许可证，加上清单共五个文件。根目录另放的开发笔记不会被安装或计入指纹；若选中整个子目录，务必检查其中是否有私有配置或用户数据。

例如 `files = ["run", "src/", "contracts/ui/"]` 会递归交付两个目录中的所有普通文件，根清单自动随包交付。目录里新增文件不需要逐项登记。当前不支持通配符或排除规则：即使 `.gitignore` 忽略了 `src/__pycache__/`，本地安装仍会选中其中的文件；Git 来源只读取指定提交。请核对实际交付的那份快照，不要直接复用另一来源的指纹。

实际入口须是包内可执行的普通文件。脚本要有可用的解释器，作者需说明操作系统、运行时和硬件要求。宿主安装时不执行包内代码，不提供 `prepare` 钩子，也不代为安装依赖。入口在启动时可使用[模块自己的缓存目录](configuration.md#资源与持久化)。

使用普通用户和可信的 Linux 本地文件系统，运行根与源目录分开。同一运行根一次只能由一个宿主管理，同一包只有一份程序生效。

## 从 Git 安装

`--git` 后接 `https://`、`ssh://git@host/path`、本地仓库目录或 `file:///绝对路径`，不是网页的 `tree` 链接。本地目录不加 `--git` 时读取当前文件，加上后只读已提交内容。需要系统 Git，可用 SSH Agent 和预先信任的主机密钥。不要把密码、令牌放入 URL。没有凭据提示，不读用户 Git URL 重写或凭据助手，可显式传递 HTTPS 代理环境变量。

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

表中省略 `tenon --root ROOT`。`MODULE` 是三段完整身份，`SERVICE` 是两段服务名。先独立核对来源、文件范围和权限，再使用 `inspect` 输出中 `fingerprint=` 后的完整值。本地目录只给 `--approve` 不会绑定内容。固定指纹不能证明发布者身份，也不覆盖外部解释器、运行配置或包外模型。

宿主运行时在原终端逐行输入 `status`、`enable`、`disable`、`grant`、`revoke` 或 `stop`。撤权与授权参数相同，只把 `grant` 换成 `revoke`。默认拒绝破坏必要依赖的停用；明确接受影响时使用 `disable MODULE --cascade`。停用和撤权的后果见[生命周期](../architecture/runtime.md)。不要把模块输出接到管理标准输入。

## 从旧版升级

替换同一包 ID 的程序时，升版、同版替换和降版都用 `upgrade`。例如把 `1.2.0` 换成另一份 `1.2.0` 或换回 `1.1.0`，都要重新审阅候选包。**降版不等于恢复数据**：先在隔离副本检查目标程序能否读取存量数据。备份程序、部署记录、配置、模块数据和外部存储，核实没有旧进程仍在写。先停用将移除的模块及受影响的消费者。升级前结束 `run`。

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

已绑定的包升级时不能省略新指纹。升级会验证原先启用的目标，成功不等于宿主持续运行。重新核对声明、服务许可和启用意图，再 `run` 并做一次实际业务调用。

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

- `pending`：新版本已切换但尚未完成验证。停止写入，保留原程序和新增数据，修复配置、依赖或存储问题后用 `recover` 重验。不要手改状态文件，也不要直接换回旧二进制。
- `quarantined`：整包核对不通过。不要把当前观察到的异常内容当成新批准值。先按[整包校验与恢复](../architecture/management.md#可选整包指纹)查明原因。
- `verified`：本次检查与已批准内容一致，不表示模块已就绪。`unbound` 表示尚未绑定整包指纹。

卸载时用 `uninstall PACKAGE`，参数是两段包 ID。卸载移除程序，不等于删除配置、缓存、持久数据或外部数据库。不可恢复时要从经过验证的成套备份恢复，不要凭目录名猜测生效版本。
