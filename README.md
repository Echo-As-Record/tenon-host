# Tenon Host

Tenon 是一个模块化软件运行框架。开发者可以使用不同的编程语言编写独立的功能模块，由 Tenon 统一管理它们的运行。各个模块之间可以通过 Tenon 交换信息、相互协作，共同构成一个完整的服务。

![Go 编写的 Web 服务器、Python 编写的业务逻辑、Rust 编写的数据库和 C++ 编写的图像处理模块通过 Tenon Host 协作](docs/assets/tenon-architecture.svg)

## 部署使用

Tenon 目前支持 Linux。使用以下命令来下载 dev 分支，从源码编译，然后使用 cargo 安装：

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
