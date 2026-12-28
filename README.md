# Tenon Host

Tenon 是面向单机应用的模块化运行框架。不同语言编写的程序通过统一的生命周期和轻量 RPC 协作。软件包是交付单位，模块独立启停，服务是调用双方的约定。

**[模块开发指南](docs/developer/README.md)** · [运行第一个模块](docs/developer/getting-started.md) · [提供和调用服务](docs/developer/services.md) · [进程协议](docs/protocol/README.md)

**当前为开发版本。** 在 Linux 上可以安装本地目录包或 [Git 快照](docs/developer/delivery.md#从-git-安装)，按模块启停与授权，运行双向 RPC，升级、恢复或卸载程序并保留数据。模块可显式允许管理员[补充可选服务依赖](docs/architecture/management.md#部署补充依赖)，也可启用 [Linux Pipe](docs/protocol/pipe.md) 直传大文件。

用 `tenon --root ./runtime status` 初始化空目录，操作示例见[交付与升级](docs/developer/delivery.md)。协议仍在验证。跨语言替换和故障隔离见[集成测试](tests/cross_language.rs)，开发进度与外部应用验收范围见[里程碑](docs/roadmap.md)。

```bash
cargo run --locked -- --version
```

预期输出为 `tenon 0.1.0`。初期平台是 Linux，使用 Rust 2024；工具链、检查命令与贡献流程见[宿主贡献指南](CONTRIBUTING.md)。本项目采用 [Apache-2.0](LICENSE)。

用 [`outdated` 检查来源、`upgrade --tracked` 手动替换](docs/developer/delivery.md#检查来源与主动替换)；不自动应用远端变更。

**[源码交付与外部应用验证](docs/roadmap.md#源码交付)**：可用清单的 [`files`](docs/architecture/model.md#本地目录的交付范围) 从本地目录选出交付内容。同版替换和降版也用 `upgrade`。模块入口可在初始化前通过 [`TENON_MODULE_CACHE`](docs/developer/configuration.md#资源与持久化) 取得自己的缓存路径。

本地目录安装可选[整包指纹](docs/architecture/management.md#可选整包指纹)；Git 交付和 `upgrade --tracked` 必须核对目标指纹。旧安装不会自动获得校验保障。绑定后，实际安装内容与审批不符会被拒绝，已安装的异常包将被隔离。

**开发期变更**：模块清单不再接收 `extensions`，业务能力由 Service 描述。已有安装可在不重写程序和审批的情况下升级或卸载；请先看[迁移说明](docs/architecture/management.md#退出旧扩展表)。

## 从一次调用理解设计

一个计算应用需要 `demo.arithmetic`，但不知道由哪一种语言实现。宿主负责启动提供者，把所有获准、兼容且就绪的绑定交给应用。应用自己选择一个绑定，调用 `add`。如果提供者退出，旧绑定失效，不会悄悄指向另一个进程。

```text
消费者进程 ── call(binding, add, …) ──▶ Tenon ── invoke(…, add, …) ──▶ 提供者进程
```

Tenon 不定义业务账户、数据模型或者用户权限。第一版只承载管理员信任的模块，不是恶意代码沙箱，也不提供跨机器服务发现。

## 设计与进度

| 文档 | 内容 |
|---|---|
| [基础模型](docs/architecture/model.md) | 软件包、模块、服务、身份与版本 |
| [服务与生命周期](docs/architecture/runtime.md) | 服务发现、依赖解析、绑定、进程状态与故障恢复 |
| [配置、资源与部署管理](docs/architecture/management.md) | 配置、数据归属、权限、安装与升级 |
| [Tenon Protocol 1.0 草案](docs/protocol/README.md) | 宿主与模块之间的八种基础方法及完整调用示例 |
| [设计决策索引](docs/decisions/README.md) | D 系列取舍、T1–T3 交付边界与 P1–P3 源码交付设计 |
| [开发路线](docs/roadmap.md) | 实现范围、里程碑与验收条件 |
| [Linux Pipe 扩展](docs/protocol/pipe.md) | 复用 Binding 交付匿名管道，两端直传大文件；含无 SDK 示例 |
| [Python 模块 SDK](sdk/python/README.md) | Linux / asyncio 的可选模块端实现，支持协议 1.0 和 Pipe，不预设业务权限 |
| [宿主贡献指南](CONTRIBUTING.md) | 构建、测试、贡献与评审流程 |
