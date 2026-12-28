# 模块之间的协作

让两个进程一起算出 `3 + 5`。这次把两个模块装进同一个包：`engine` 提供 `demo.arithmetic`，`client` 等它可用后调用 `add`，把返回值写进自己的数据目录。最后撤回一次许可，观察消费者如何等待和恢复。

本例使用 [Python 模块 SDK](../../sdk/python/README.md) 处理协议读写、并发、取消和关机。它是可选实现；换语言时对照[进程协议](../protocol/README.md)即可。请按[准备宿主](getting-started.md#准备宿主)设置 `HOST` 和 `TENON`。在普通用户的新练习目录使用 Bash 和 `/usr/bin/python3` 3.11+。

## 准备交付目录

从构建宿主的同一份源码中复制 SDK 与许可证。这里只用普通 RPC，因此可以只复制 SDK 的入口文件。两个模块共用一份只读代码，运行时仍是两个进程。

```bash
mkdir -m 700 calc calc-runtime
cp "$HOST/sdk/python/tenon_sdk/__init__.py" calc/tenon_sdk.py
cp "$HOST/sdk/python/LICENSE" calc/LICENSE
```

保存为 `calc/package.toml`。消费者要求 `1.1`，引擎提供 `1.2`，主版本相同且次版本足够高。实际调用时提供者收到 `1.2`，不是消费者的最低要求。`protocol = "1.0"` 是另外一层版本。

```toml
manifest_version = 1

[package]
namespace = "demo"
id = "calc"
version = "0.1.0"
files = ["engine.py", "client.py", "tenon_sdk.py", "LICENSE"]

[[modules]]
id = "engine"
version = "0.1.0"
protocol = "1.0"
command = ["./engine.py"]

[modules.provides]
"demo.arithmetic" = ["1.2"]

[[modules]]
id = "client"
version = "0.1.0"
protocol = "1.0"
command = ["./client.py"]

[[modules.requires]]
service = "demo.arithmetic"
version = "1.1"
```

## 提供服务

保存为 `calc/engine.py`。`-I` 不自动搜索脚本目录，因此只将受审包目录加入搜索路径。示例只接受指定模块的两个小整数，不把异常内容发给调用者。

```python
#!/usr/bin/python3 -ISB
import asyncio
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tenon_sdk import ServiceError, Session


async def start(config):
    pass


async def invoke(request_id, params):
    if (params["caller"]["module"] != "demo.calc.client"
            or params["service"] != "demo.arithmetic"
            or params["version"] != "1.2" or params["method"] != "add"):
        raise ServiceError("demo.arithmetic.unsupported")
    args = params["arguments"]
    if set(args) != {"a", "b"} or not all(
        type(n) is int and abs(n) <= 1000 for n in args.values()
    ):
        raise ServiceError("demo.arithmetic.invalid")
    return args["a"] + args["b"]


async def main():
    peer = await Session.stdio()
    await peer.run("demo.calc.engine", "0.1.0", start, invoke)


asyncio.run(main())
```

## 选择绑定并调用

保存为 `calc/client.py`。选择指定引擎是这个应用的决定，不是宿主默认选择列表第一项。每次新实例只进行一次计算，成功后追加一行结果并等待停止。

```python
#!/usr/bin/python3 -ISB
import asyncio
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tenon_sdk import ServiceError, Session


async def invoke(request_id, params):
    raise ServiceError("demo.calc.unsupported")  # 消费者不提供业务方法


async def main():
    peer = await Session.stdio()
    operands = {"a": 3, "b": 5}

    async def start(config):
        if config.keys() - operands.keys() or not all(
            type(n) is int and abs(n) <= 1000 for n in config.values()
        ):
            raise ValueError("invalid operands")
        operands.update(config)

    async def work():
        binding = peer.select("demo.arithmetic", "demo.calc.engine", "1.1")
        if binding is None:
            raise RuntimeError("expected engine unavailable")
        answer = await peer.call(binding, "add", operands, timeout_ms=3000)
        result = Path(peer.resources["data"]) / "answers.txt"
        with result.open("a", encoding="utf-8") as stream:
            print(answer, file=stream)
        await peer.stopping.wait()

    await peer.run("demo.calc.client", "0.1.0", start, invoke, work)


asyncio.run(main())
```

这里的 `work` 是自主工作，没有上游请求。如果从 `invoke` 内反调其他服务，给 `peer.call` 传 `parent=request_id`，继承上游剩余预算。调用失败时本例让实例退出。宿主可能重启实例，从而再次执行 `work`。不要把这段演示直接用于扣款等不可重复的操作；真实写操作需要业务幂等键并先判断[执行状态](../protocol/README.md#错误与执行状态)。

## 两端分别授权

```bash
chmod 700 calc/engine.py calc/client.py
calc_host() { "$TENON" --root "$PWD/calc-runtime" "$@"; }
calc_host inspect "$PWD/calc"
```

检查清单、两个入口、SDK 和许可证，确认这五个文件是准备运行的内容，再手动填入刚才审阅的整包指纹。这里只授予这一项服务所需的两端许可。

```bash
read -r -p '已核对的指纹：' CALC_FP
calc_host install "$PWD/calc" --approve --expected-fingerprint "${CALC_FP:?}"
calc_host grant demo.calc.engine provide demo.arithmetic
calc_host grant demo.calc.client consume demo.arithmetic
calc_host enable demo.calc.engine
calc_host enable demo.calc.client
calc_host run
```

在管理终端输入 `status`，确认两个模块都已 `Ready`。另开一个 Bash 终端，进入同一练习目录，只读检查合成结果：

```bash
cat calc-runtime/data/demo.calc.client/answers.txt
```

第一次应看到一行 `8`。`Ready` 不代表调用已完成；如果还没有文件，先检查消费者状态。模块本身只使用 `resources.data`，不应推算其他模块的路径。

## 撤回许可再恢复

回到正在运行的管理终端，逐行操作。每次 `status` 要等状态稳定后再继续。

```text
revoke demo.calc.client consume demo.arithmetic
status
grant demo.calc.client consume demo.arithmetic
status
```

撤权后引擎仍为 `Ready`。消费者失去唯一的必要依赖，停止后进入 `Waiting`，并未被永久停用。恢复许可后，消费者用新的实例和绑定启动，第二个终端应能读到两行 `8`。**第二行来自新实例执行 `work`，不是宿主重放旧 RPC。** 最后在管理终端输入 `stop`。

要让同一个计算器改算 `10 + 7`，试试[配置与资源](../reference/configuration.md#用同一份程序算出不同的结果)。如果需要在多个引擎中选择，或允许某个依赖暂时为空，见[服务与生命周期](../reference/runtime.md)。
