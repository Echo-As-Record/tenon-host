# 参与 Tenon 开发

欢迎参与 Tenon 的开发。你可以通过报告问题、提出建议、完善文档或提交代码等方式参与本项目。

如果你想用 Tenon 开发自己的应用，请从[认识 Tenon](guide/README.md)开始。要运行已有应用，请看[部署 Tenon](guide/install.md)。

## 开发环境

Tenon Host 使用 Rust 编写，目前在 Linux 上开发和测试。只构建宿主时，需要 Git、rustup 和可用的 C 链接器。运行完整测试还需要 Python 和 Node.js。

| 工具 | 版本要求 | 用途 |
| --- | --- | --- |
| Linux | 测试使用内核 5.11 或更高版本 | 进程监管与通信 |
| Git | 系统可执行文件 | 源码管理与 Git 软件包交付测试 |
| Rust | 1.91.1 | 构建和检查宿主 |
| Python | `/usr/bin/python3`，3.11 或更高版本 | SDK 和跨进程测试 |
| Node.js | 18 或更高版本，`node` 在 `PATH` 中 | 跨语言集成测试 |
| uv | CI 使用 0.13.6 | Python SDK 打包和隔离安装 |

进入仓库后，rustup 会按 [rust-toolchain.toml](../rust-toolchain.toml) 选择工具链，并准备 rustfmt 和 Clippy。首次运行可能需要联网下载，无需更改系统默认版本。

## 获取源码

日常开发基于 `dev` 分支。没有写入权限时，先在 GitHub 上 Fork 仓库，用自己的仓库地址替换下面的克隆地址，并确认 Fork 包含 `dev` 分支。

```bash
git clone --branch dev https://github.com/eupho-project/tenon-host.git
cd tenon-host
rustup show active-toolchain
```

## 项目结构

| 位置 | 内容 |
| --- | --- |
| [src/main.rs](../src/main.rs)、[src/lib.rs](../src/lib.rs) | 命令行入口与库入口 |
| [identity.rs](../src/identity.rs)、[version.rs](../src/version.rs)、[manifest/](../src/manifest/) | 身份、版本和清单校验 |
| [delivery.rs](../src/delivery.rs)、[integrity.rs](../src/integrity.rs) | 交付范围与软件包完整性 |
| [deployment.rs](../src/deployment.rs)、[management/](../src/management/) | 运行资源、安装、升级与恢复 |
| [host.rs](../src/host.rs)、[host/](../src/host/)、[lifecycle.rs](../src/lifecycle.rs) | 模块调度、调用路由与进程生命周期 |
| [discovery.rs](../src/discovery.rs)、[rpc.rs](../src/rpc.rs)、[pipe.rs](../src/pipe.rs) | 服务发现、双向 RPC 与数据管道 |
| [sdk/python/](../sdk/python/) | Python SDK 实现和单元测试 |
| [examples/](../examples/)、[tests/](../tests/) | 示例程序和集成测试 |
| [docs/](./) | 使用、部署和项目开发文档 |

了解进程如何协作，见[宿主运行时实现](architecture/runtime.md)；了解安装和恢复如何保持一致，见[宿主部署管理实现](architecture/management.md)。设计取舍和验收范围分别记录在[设计决策](decisions/README.md)和[开发路线](roadmap.md)中。

## 构建与运行

在仓库根目录构建调试版本，用独立的临时目录启动空宿主：

```bash
cargo build --locked
cargo run --locked -- --version
ROOT=$(mktemp -d)
cargo run --locked -- --root "${ROOT:?}" init
cargo run --locked -- --root "$ROOT" run
```

在管理终端输入 `status` 查看状态，输入 `stop` 退出。测试只用合成数据和独立的运行目录，不使用现有部署。确认宿主和模块已退出后，再清理本次临时目录。

```bash
cargo build --locked --release
./target/release/tenon --version
```

默认情况下，调试和发布版本分别在 `target/debug/` 和 `target/release/`。`--locked` 要求依赖解析与仓库中的锁文件一致。

## 测试与检查

### Tenon Host

提交前在仓库根目录执行以下检查，并确认发布版本可以构建：

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
git diff --check
```

开发时可以按改动范围单独运行测试。例如，修改服务发现后运行 `cargo test --locked --test discovery`；修改路由或进程回收后，分别运行 `cargo test --locked --test routing` 或 `cargo test --locked --test lifecycle`。单独测试通过后仍要运行完整检查。

### Python 模块端

```bash
python3 -B -W error -m unittest discover -s sdk/python -v
cargo test --locked --test python_sdk --test pipes
cmp LICENSE sdk/python/LICENSE
```

[单元测试](../sdk/python/test_tenon_sdk.py)覆盖协议和异步回调，[Pipe 测试](../sdk/python/test_pipe.py)覆盖描述符交付与资源回收，[互操作测试](../tests/python_sdk.rs)会用真实宿主启动模块。按 [Python SDK 安装与交付](sdk/python.md#安装与交付)构建源码包和 wheel，验证隔离安装后可以导入。修改根许可证时同步 SDK 的副本。完整流程见 [CI 工作流](../.github/workflows/ci.yml)。

## 开发规范

### 代码与依赖

- 代码标识符使用英文，注释和文档以中文为主。优先使用简单、清晰的实现，避免为尚未出现的需求预建抽象。
- 可复用机制放在库中，命令入口负责参数解析和调用。通用能力由宿主提供，业务逻辑留给模块。
- 优先通过公开行为验证改动，覆盖正常、失败和恢复路径。修复缺陷时尽量补充能复现原问题的回归测试。
- 优先使用标准库或已有依赖。引入依赖时说明用途、替代方案及维护成本，核对许可证、最低 Rust 版本和启用的特性。可用 `cargo tree --locked -e features` 检查依赖树。
- 修改协议、清单或持久化格式时，说明兼容性和迁移路径，同步维护示例、测试和决策记录。

### 文档组织

仓库根目录的 [README](../README.md) 用于介绍项目。其余 Markdown 文档统一放在 `docs/`，由文档站按软件版本收录。新增文档不需要在仓库首页逐篇列出。

| 位置 | 内容 |
| --- | --- |
| `guide/` | 入门教程和宿主部署指南 |
| `reference/` | 功能、部署管理与命令行参考 |
| `protocol/` | 进程协议和可选扩展 |
| `sdk/` | 各语言 SDK 的使用方法和 API |
| `architecture/` | 宿主内部实现 |
| `decisions/` | 设计依据和取舍 |
| `CONTRIBUTING.md`、`roadmap.md` | 贡献流程和开发路线 |

使用 GitHub Flavored Markdown，首行写一级标题。每篇围绕一个主题独立成文，使用标题层级组织内容，不跨文件连续编号。保留有引用意义的决策号、里程碑和协议版本。同一规则只在一处完整定义，其他文章使用相对链接引用。提交前检查链接和锚点，解析 JSON、TOML 示例，验证关键操作。

新增、移动或删除文章时，在[文档站收录清单](https://github.com/eupho-project/docs/blob/main/sources.toml)同步更新路径和导航分组，另提关联 PR。移动页面尽量保留原页面键，验证新旧版本的构建、导航、链接和搜索。只改正文无需调整清单。

## 提交贡献

### 分支管理

`main` 是默认分支，`dev` 用于日常集成。请基于上游最新的 `dev` 创建工作分支。直接克隆上游仓库时可以执行：

```bash
git fetch origin dev
git switch -c feat/example origin/dev
```

如果 `origin` 是自己的 Fork，先同步上游的 `dev`。分支名可按用途选择 `feat/`、`fix/`、`docs/` 或 `refactor/` 等前缀。

### 提交规范

每个提交解决一个明确的问题。建议使用 `类型(范围): 简要说明`，范围可以省略。例如：

```text
feat(discovery): 支持服务提供者元信息
fix(runtime): 修复模块退出时的资源回收问题
docs: 完善软件包部署说明
```

### Pull Request

复核暂存内容并扫描密钥，避免提交令牌、私有配置、真实业务数据或运行目录。把可独立合并的改动以 Ready for review 状态提交到上游 `dev`，说明目的、主要变化、测试结果、兼容性影响和关联 Issue。区分已实现的行为、实际验证过的场景和尚未验证的部分。通过 CI 和人工评审后再合并。
