# 开发与评审

## 本地构建

使用 Linux、Git、rustup 和可用的 C 链接器。进入项目根目录后，rustup 将按 [rust-toolchain.toml](rust-toolchain.toml) 选择已验证的稳定工具链。初始最低支持版本和固定验证版本相同，均为 Rust 1.91.1。无需改变用户的默认版本。软件版本使用 [semver](https://crates.io/crates/semver) 解析并比较优先级，避免自行维护预发布标识和构建元数据规则；标准库没有 SemVer 实现。仅启用默认特性，升级时复核最低 Rust 版本、依赖树和版本测试。

软件包描述使用 [toml](https://crates.io/crates/toml) 的 `std`、`parse` 和 `serde` 特性读取结构化表。标准库没有 TOML 解析器；直接从表中取字段，便于先识别格式代际，再拒绝剩余的未知字段。无需单独依赖 `serde` 派生宏或启用 TOML 写入器。依赖升级时检查 `cargo tree --locked -e features`、旧清单迁移和非法输入用例。锁文件还可能包含未参与当前构建的可选包。

```bash
rustup show active-toolchain
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release
./target/release/tenon --version
```

首次运行可能需要下载工具链。若将 rustup 和 Cargo 放在专用目录，先为当前 shell 设置 `RUSTUP_HOME`、`CARGO_HOME`，并确保 rustup 代理在 PATH 中。使用 `--locked` 保证提交的锁文件与清单一致。

## Python 模块端

[Python SDK](sdk/python/README.md) 只在模块进程中使用。互操作用例使用 `/usr/bin/python3`（3.11+）。在仓库根执行：

```bash
python3 -B -W error -m unittest discover -s sdk/python -v
cargo test --locked --test python_sdk --test pipes
cmp LICENSE sdk/python/LICENSE
```

再按[安装与交付](sdk/python/README.md#安装与交付)构建源码包和 wheel，验证隔离安装后可导入。CI 使用 uv 0.13.6；`uv_build` 只负责生成标准发行物和许可证元数据，运行时不依赖它。变更根许可证时同步 SDK 副本。

[单元测试](sdk/python/test_tenon_sdk.py)验证协议和异步边界；[Pipe 测试](sdk/python/test_pipe.py)使用真实 Unix 套接字和管道验证乱序交付、身份核对、背压与回收；[宿主测试](tests/python_sdk.rs)在临时目录启动两个[独立进程](tests/fixtures/sdk_module.py)，验证发现、版本、乱序结果、业务错误、超时恢复和正常关闭。测试不需要外部应用、凭据或现有实例。

## 变更流程

1. `main` 为默认分支；从最新 `dev` 创建阶段分支，验收通过、可独立合并的改动向 `dev` 提交 Ready for review PR。仅经过人工评审再合并。初始化分支不等于产品发布。
2. 让一个提交解决一个可解释的问题。新增依赖时说明用途、标准库方案的不足及维护成本。不要为了目录完整性预建空模块。
3. 库提供可复用机制，二进制负责进程入口与 CLI。测试优先观察公开行为；接口变更应覆盖失败和恢复路径。示例和日志只能使用合成资料，不提交令牌、配置秘密、真实原件或本地运行目录。
4. 运行上述命令与 `git diff --check`，复核暂存内容并做密钥扫描。CI 见 [ci.yml](.github/workflows/ci.yml)。只读验证不负责打包发布，不能替代人工评审。
5. 设计和说明以中文为主，代码标识符使用英文。修改契约时同步检查版本兼容性、示例和决策索引；逐一验证相对链接，解析 JSON/TOML 示例。将设计目标、实际实现和验收证据分开陈述。
6. 提交前若新增、移动或删除开发者文档，核对[独立文档站的收录清单](https://github.com/eupho-project/docs/blob/main/sources.toml)中 `[tenon.pages]` 的页面键与路径。需要调整收录时，在文档站另提关联 PR，移动页面尽量保留原键；用含变更的上游提交验证构建、导航、站内链接和搜索，确认旧版本不混入新页。仅修改已收录页面的正文无需改清单。

## 文档组织

教程放在 [guide](docs/guide/README.md)，公开行为和操作规则放在 [reference](docs/reference/)，消息格式放在 [protocol](docs/protocol/README.md)。语言 API 随各自 SDK 维护。宿主[运行时](docs/architecture/runtime.md)和[部署管理](docs/architecture/management.md)的实现约束、[决策依据](docs/decisions/README.md)及[验收进度](docs/roadmap.md)留在仓库。

- 每份文档默认是相对独立的说明单元，明确其主题和适用范围。
- 使用标题层级表达结构，普通文档不手动编号，不跨文件延续章节编号。
- 连续教程或需要稳定条款引用的正式规范可明确采用独立编号体系。
- 文档间通过语义明确的相对链接引用，避免依赖章节位置。
- 同一项规则保留一个主要维护位置，不在多份文档中重复定义。
- 设计决策、里程碑和协议版本等具有引用意义的标识应予保留。

## 评审入口

从 [Cargo 清单](Cargo.toml)、[库入口](src/lib.rs) 和[命令入口](src/main.rs)定位改动，按[决策索引](docs/decisions/README.md)核对设计。M0 的[版本查询](tests/cli.rs)只验证打包与执行链路。按改动范围检查相应的集成测试，例如[部署补充依赖](tests/deployment_requires.rs)、[跨语言 RPC 与故障隔离](tests/cross_language.rs)、[Git 交付与主动更新](tests/git.rs)和 [Pipe](tests/pipes.rs)。外部应用的验收范围见[里程碑](docs/roadmap.md)。

## 运行时依赖

M3 使用 serde_json 表示协议值并启用浮点往返，libc 读取 Linux 有效身份及无跟随标志，测试用 tempfile 管理隔离目录。标准库缺少对应的 JSON 编码、有效 UID 和安全临时目录接口。升级须核对 Linux ABI、数值边界、最低工具链和依赖特性。

M4 使用 Tokio 驱动进程、管道、限长队列、信号及计时器。标准库无异步进程事件循环。升级复查进程退出、读写取消安全与特性树，测试需要 Linux 内核 5.11+ 和 Python 3。

M8 使用 serde 派生宏对持久化管理记录做强类型编解码和未知字段检查，避免手工字段转换遗漏恢复状态。升级时复查宏依赖、状态代际和中断恢复测试。管理命令需在 Linux 本地文件系统执行。

M9 集成测试需要 PATH 中可用的 Node.js 18+。通过 process.execPath 为临时夹具写入绝对解释器路径，模块不继承宿主 PATH。测试保持同一 Rust 宿主和 Python 消费者代码，在停止夹具后以 Node.js 替换 Python 提供者。另用文件信号控制阻塞及异常退出，核对独立调用链的乱序结果与实例连续性。仅测试进程内目录的实现替换，实际安装升级由 M8 管理测试覆盖。

T2 使用 [RustCrypto sha2](https://crates.io/crates/sha2) 0.10.9（关闭默认特性）流式核验包内文件。标准库没有 SHA-256，避免自制摘要实现或依赖外部命令与其输出格式。升级时核对 `cargo tree --locked -p sha2`、Rust 最低版本、ARM64 构建和[固定字节向量](src/integrity.rs)；改变编码须独立设计版本及旧审批迁移。运行 `cargo test --locked --test integrity` 验证真实 CLI 及隔离恢复，不使用现有部署目录。

P2 使用系统 Git 读取源码对象，测试仅使用临时本地仓库。将已有的 `tempfile` 从开发依赖移至运行依赖，用于唯一、私有且出错时自动回收的临时目录，避免自行处理碰撞和所有退出分支。未新增锁定包；更新时仍需复核 Linux 支持、最低 Rust 版本和清理测试。
