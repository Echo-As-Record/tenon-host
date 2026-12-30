# Tenon Host

Tenon 是一个模块化软件运行框架。开发者可以使用不同的编程语言编写独立的功能模块，由 Tenon 统一管理。各模块通过 Tenon 交换信息、相互协作，共同构成一个完整的应用程序。

![Go 编写的 Web 服务器、Python 编写的业务逻辑、Rust 编写的数据库和 C++ 编写的图像处理模块通过 Tenon Host 协作](docs/assets/tenon-architecture.svg)

## 获取 Tenon

可以使用预编译的可执行文件，也可以自行从源码编译。

### 下载可执行文件

Tenon 提供适用于 Linux `x86\_64` 和 `ARM64` 的预编译可执行文件，可以从 [GitHub Releases](https://github.com/eupho-project/tenon-host/releases) 下载。以 ARM64 为例：

```bash
curl -fLO https://github.com/eupho-project/tenon-host/releases/download/rolling-main/tenon-linux-arm64.tar.gz
tar -xzf tenon-linux-arm64.tar.gz
./tenon --version
```

如需使用 `dev` 分支的开发版本，请登录 GitHub，从 [GitHub Actions](https://github.com/eupho-project/tenon-host/actions/workflows/ci.yml) 中下载对应的构建产物。

将解压后的 `tenon` 放入 `PATH` 中的目录即可使用。

### 从源码编译

从源码编译需要在本地安装 Git、Rust 工具链和 C 链接器。

```bash
git clone https://github.com/eupho-project/tenon-host.git
cd tenon-host
cargo install --locked --path .
tenon --version
tenon --help
```

如需编译开发版本，在克隆仓库时指定 `dev` 分支：

```bash
git clone --branch dev https://github.com/eupho-project/tenon-host.git
```

## 简单使用

Tenon 使用独立的运行目录保存软件包、配置和模块数据，默认以当前工作目录作为运行目录。

首次使用时，新建目录（此处以 `$HOME/tenon-data` 为例），初始化后启动宿主：

```bash
mkdir -m 700 "$HOME/tenon-data" &&
  cd "$HOME/tenon-data" &&
  tenon init &&
  tenon run
```

在同一终端输入 `help` 查看可用命令，输入 `status` 查看模块状态和等待原因（空宿主只输出 `ok`），用 `status --verbose` 核对服务声明和许可。输入 `stop` 退出，下次在该目录执行 `tenon run` 即可。

## 了解更多

[Tenon 文档](https://eupho-project.github.io/docs/tenon/)

本项目采用 [Apache-2.0](LICENSE)。
