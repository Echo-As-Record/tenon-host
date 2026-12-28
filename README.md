# Tenon Host

Tenon 是一个在 Linux 上运行模块化软件的本地宿主。一个应用可以由不同语言编写的多个程序组成。Tenon 负责启动和停止它们，找到可用的服务，并在获准的进程之间转发调用。

例如，计算器界面调用 `demo.arithmetic` 的 `add` 方法。只要服务契约不变，把 Python 算术引擎换成另一个实现，不需要修改界面或宿主。

```text
计算器应用
  界面进程 ── call(绑定, add, …) ──▶ Tenon Host ── invoke ──▶ 算术引擎进程
           ◀────────── 8 ──────────            ◀──── 8 ──────
```

**软件包**决定哪些程序一起安装和升级，**模块**决定哪些程序可以独立配置、授权和启停，**服务**约定模块之间能做什么。一个包可以包含多个模块。同包并不意味着彼此有权调用。

如果只是复用几个函数，直接使用库更简单。需要独立启停、替换实现或跨语言协作时，再考虑拆成模块。Tenon 面向管理员信任的本机程序，不提供恶意代码沙箱或跨机器服务发现。业务账号、用户权限和数据迁移由应用负责。

## 构建与体验

当前为开发版本。使用普通用户，在 Linux 上准备 Git、rustup 和 C 链接器。仓库指定 Rust 1.91.1。以下命令在新的练习目录中执行：

```bash
git clone --branch dev https://github.com/eupho-project/tenon-host.git
cd tenon-host
cargo build --locked --release
./target/release/tenon --version
ROOT=$(mktemp -d)
./target/release/tenon --root "${ROOT:?}" run
```

版本命令应输出 `tenon 0.1.0`。`run` 启动一个空宿主。在同一终端输入 `status`，此时还没有模块；输入 `stop` 回到 Shell。`ROOT` 指向本次练习的临时运行目录，不要把现有部署当作练习环境。

接下来可以[开发第一个模块](docs/guide/getting-started.md)，或运行[两个模块协作的计算器](docs/guide/services.md)。前者只用 Python 标准库，后者使用随仓库提供的可选 SDK。安装自己的软件包时，先阅读[部署与管理](docs/reference/deployment.md)。

## 使用 Tenon

- [开发者指南](docs/guide/README.md) · [在线文档](https://eupho-project.github.io/docs/tenon/dev/)
- [软件包与模块](docs/reference/package.md) · [服务与生命周期](docs/reference/runtime.md) · [配置与资源](docs/reference/configuration.md)
- [部署与管理](docs/reference/deployment.md) · [命令行参考](docs/reference/cli.md)
- [Tenon Protocol 1.0](docs/protocol/README.md) · [Linux Pipe 1.0](docs/protocol/pipe.md) · [Python SDK](sdk/python/README.md)

## 参与开发

从[贡献指南](CONTRIBUTING.md)开始。宿主内部的[运行时](docs/architecture/runtime.md)和[部署管理](docs/architecture/management.md)分别说明进程协作与持久化机制。设计取舍见[决策记录](docs/decisions/README.md)，进度和验收范围见[开发路线](docs/roadmap.md)。

本项目采用 [Apache-2.0](LICENSE)。
