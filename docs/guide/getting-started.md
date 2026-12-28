# 开发第一个模块

这次只写两个文件：一份清单和一个 Python 脚本。完成后，你能在宿主中看到 `demo.hello.worker` 进入 `Ready`，再让它有序退出。这次练习不需要 SDK，也不涉及业务账号或网络服务。

## 准备宿主

使用普通用户、Linux 本地文件系统、Bash、Git、rustup、C 链接器和 `/usr/bin/python3`（3.11+）。请在**新的练习目录**操作，不要使用已有部署目录。下面假定 Cargo 使用默认的 `target/` 路径。

```bash
git clone --branch dev https://github.com/eupho-project/tenon-host.git host
HOST="$PWD/host"
(cd "$HOST" && cargo build --release --locked)
TENON="$HOST/target/release/tenon"
"$TENON" --version
```

这会取得开发分支。如果阅读的是某个历史版本，请在编译前用 `git -C "$HOST" checkout --detach <完整提交号>` 切到本文对应的修订。已有同一提交的检出和可执行文件时，直接设置 `HOST`、`TENON` 两个绝对路径即可。以下操作沿用同一终端。

## 写一个包

```bash
mkdir -m 700 hello hello-runtime
```

把下面的内容保存为 `hello/package.toml`。`demo.hello` 是安装时用的包名；启停时用完整模块名 `demo.hello.worker`。

```toml
manifest_version = 1

[package]
namespace = "demo"
id = "hello"
version = "0.1.0"

[[modules]]
id = "worker"
version = "0.1.0"
protocol = "1.0"
command = ["./worker.py"]
```

## 接受初始化并报告就绪

保存为 `hello/worker.py`，第一行必须是解释器路径。宿主先发 `tenon.initialize`，模块用同一编号回复。准备完成后，模块自己发起 `tenon.ready`，等宿主确认。两个方向独立编号，所以示例中的两次请求都可以用 `1`。

```python
#!/usr/bin/python3 -ISB
import json
import sys


def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)


def read():
    limit = 1024 * 1024
    line = sys.stdin.buffer.readline(limit + 1)
    if not line:
        raise SystemExit(1)  # 失联，不当作正常关机
    if len(line) > limit or not line.endswith(b"\n") or b"\r" in line:
        raise ValueError("invalid frame")
    return json.loads(line.decode("utf-8"))


init = read()
params = init["params"]
if (init["method"] != "tenon.initialize" or params["protocol"] != "1.0"
        or params["module"] != {"id": "demo.hello.worker", "version": "0.1.0"}):
    raise SystemExit(1)
send(id=init["id"], result={})
send(id=1, method="tenon.ready", params={})

while True:
    msg = read()
    if msg.get("method") == "tenon.shutdown":
        send(id=msg["id"], result={})
        break
    if "method" not in msg and msg["id"] == 1:
        if msg.get("result") != {}:
            raise SystemExit(1)
        continue
    if "id" in msg and "method" in msg:
        send(id=msg["id"], error={"code": -32601, "message": "Unknown method"})
```

这段循环只适合没有服务和并发业务的练习。不要在 `stdout` 打印调试信息；它连接的不是你的终端，而是宿主的[协议管道](../protocol/README.md#传输与消息格式)。

## 检查、安装、启用

```bash
chmod 700 hello/worker.py
hello_host() { "$TENON" --root "$PWD/hello-runtime" "$@"; }
hello_host inspect "$PWD/hello"
```

核对包里只有清单和脚本，检查入口及源码。确认可信后，手动粘贴 `fingerprint=` 右侧的完整值，包含 `sha256-v1:` 前缀。不要直接把命令输出管道接到批准步骤。

```bash
read -r -p '已核对的指纹：' HELLO_FP
hello_host install "$PWD/hello" --approve --expected-fingerprint "${HELLO_FP:?}"
hello_host enable demo.hello.worker
hello_host run
```

`run` 占用当前终端。**此时输入的是管理命令，不是 Bash 命令**。先输入 `status`；若还在 `Starting`，等初始化完成后再查。看见 `Ready` 后逐行输入：

```text
disable demo.hello.worker
status
stop
```

待停用完成，`status` 中应出现 `Stopped` 和 `shutdown=Some(Graceful)`。若显示 `Stopping`，等进程退出后再查。`stop` 才会结束宿主，回到 Bash。`disable` 还会保存停用意图，下次运行前要再次启用模块。

| 现象 | 检查什么 |
| --- | --- |
| `inspect` 拒绝入口 | 路径相对包根；确认文件为可执行的普通文件 |
| 能检查，但无法启动 | 确认第一行的解释器存在，脚本使用 LF 行尾，运行目录允许执行 |
| 一直没看到 `Ready` | 核对初始化响应、`ready` 请求方向、消息换行及刷新 |
| 再开一个管理命令提示运行根被占用 | 在持有该运行根的 `run` 终端操作 |

现在你已经走过一次完整的模块生命周期。下一步，在[模块之间的协作](services.md)中给模块增加服务和依赖。如果只想查命令，见[命令行参考](../reference/cli.md)。
