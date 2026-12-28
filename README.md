# Tenon Host

Tenon 是一个模块化软件运行框架。开发者可以使用不同的编程语言编写独立的功能模块，由 Tenon 统一管理它们的运行。各个模块之间可以通过 Tenon 交换信息、相互协作，共同构成一个完整的服务。

![Go 编写的 Web 服务器、Python 编写的业务逻辑、Rust 编写的数据库和 C++ 编写的图像处理模块通过 Tenon Host 协作](docs/assets/tenon-architecture.svg)

## 部署使用

Tenon 目前支持 Linux。PR 合入 `main` 且两个架构的 CI 都通过后，工作流更新同一个[滚动 Release](https://github.com/eupho-project/tenon-host/releases/tag/rolling-main)。用 `uname -m` 查看本机架构：

| `uname -m` | 下载文件 | 运行环境 |
| --- | --- | --- |
| `x86_64` | [tenon-linux-x86_64.tar.gz](https://github.com/eupho-project/tenon-host/releases/download/rolling-main/tenon-linux-x86_64.tar.gz) | 在 Ubuntu 24.04 上构建，若 glibc 版本过低请从源码安装 |
| `aarch64` | [tenon-linux-arm64.tar.gz](https://github.com/eupho-project/tenon-host/releases/download/rolling-main/tenon-linux-arm64.tar.gz) | 静态链接 musl，不依赖系统 glibc |

首次发布后，可在空目录中通过固定地址下载。以 ARM64 为例：

```bash
curl -fLO https://github.com/eupho-project/tenon-host/releases/download/rolling-main/tenon-linux-arm64.tar.gz
tar -xzf tenon-linux-arm64.tar.gz
./tenon --version
```

Release 页面列出对应的提交号和两个压缩包各自的 SHA-256。将解压后的 `tenon` 放入 `PATH` 中的目录即可使用。

`dev` 不更新 Release。要下载特定提交的构建，请登录 GitHub，在 [Actions → CI](https://github.com/eupho-project/tenon-host/actions/workflows/ci.yml) 中选择 `dev` 或 `main` 的对应 `push` 运行，从 **Artifacts** 下载 `tenon-<分支>-<提交号>-linux-<架构>.tar.gz`，其中架构为 `x86_64` 或 `arm64`。

从源码安装 `dev` 分支：

```bash
git clone --branch dev https://github.com/eupho-project/tenon-host.git
cd tenon-host
cargo install --locked --path .
tenon --version
tenon --help
```

用 `tenon help install` 或 `tenon install --help` 查看单个命令的用法。[查看帮助](docs/reference/cli.md#help)不需要运行目录。

Tenon 默认把当前目录作为运行目录，保存软件包、配置和模块数据。首次使用时，新建独立的空目录，初始化后启动宿主：

```bash
mkdir -m 700 "$HOME/tenon-data" &&
  cd "$HOME/tenon-data" &&
  tenon init && tenon run
```

在同一终端输入 `help` 查看可用命令，输入 `status` 查看模块状态（空宿主只输出 `ok`），输入 `stop` 退出。下次在该目录执行 `tenon run`，或从其他目录执行 `tenon --root "$HOME/tenon-data" run`。安装示例和运行目录要求见[部署 Tenon](docs/guide/install.md)。

## 相关文档

[Tenon 文档](https://eupho-project.github.io/docs/tenon/dev/)

## 参与开发

见[贡献指南](docs/CONTRIBUTING.md)。

本项目采用 [Apache-2.0](LICENSE)。
