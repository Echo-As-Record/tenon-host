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
```

为 Tenon 选择一个独立的运行目录，用于保存已安装的软件包、配置和模块数据。以下命令使用当前用户主目录下的 `tenon-data`：

```bash
tenon --root "$HOME/tenon-data" run
```

Tenon 在前台运行。在同一终端输入 `status` 查看模块状态。首次启动时还没有安装模块，输入 `status` 只会看到 `ok`。输入 `stop` 停止宿主。再次启动时使用相同的运行目录即可沿用原有配置和数据。

## 相关文档

[Tenon 文档](https://eupho-project.github.io/docs/tenon/dev/)

## 参与开发

见[贡献指南](docs/CONTRIBUTING.md)。

本项目采用 [Apache-2.0](LICENSE)。
