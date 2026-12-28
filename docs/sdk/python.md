# Python SDK

这是 [Tenon Protocol 1.0](../protocol/README.md) 的可选模块端实现，支持双向 RPC 和 [Linux Pipe](../protocol/pipe.md)，适用于 Linux、Python 3.11+ 和 asyncio。宿主仍是 Rust 程序。`0.1.0.dev0` 是开发版本，不是已发布的 PyPI 包，也不表示 Python API 已冻结。宿主无需安装 SDK。

## 安装与交付

从与宿主相同的源码修订取 SDK。在仓库根目录执行以下命令，用 `uv` 构建 wheel 并安装到新的练习环境。构建工具只在这一步使用，SDK 本身只依赖 Python 标准库。

```bash
OUT=$(mktemp -d)
uv build --out-dir "$OUT/dist" sdk/python
uv venv --python 3.11 "$OUT/venv"
uv pip install --no-index --python "$OUT/venv/bin/python" "$OUT"/dist/*.whl
"$OUT/venv/bin/python" -I -c 'from tenon_sdk import Session, RpcError, ServiceError, Pipe'
```

禁用 `site` 的模块可在构建时从固定修订或已验证的 wheel 提取整个 [tenon_sdk 包](../../sdk/python/tenon_sdk/)，连同[许可证](../../sdk/python/LICENSE)装配到私有交付物。仅使用普通 RPC 的模块仍可只提取[入口文件](../../sdk/python/tenon_sdk/__init__.py)作为 `tenon_sdk.py`；Pipe 需要包内的 [描述符与读写实现](../../sdk/python/tenon_sdk/_pipe.py)。不要在模块启动时下载依赖。应用的包白名单、身份、签发或业务错误映射不属于 SDK。

## 从提供者开始

在模块进程内，stdin 和 stdout 专用于协议。不要向 stdout 打印日志。下面的无依赖提供者假定软件包清单已声明同名模块、版本和 `demo.math` 服务；安装、启用及授权仍由[管理流程](../reference/deployment.md)完成。需要一起运行两个进程时，可直接使用[计算器实战](../guide/services.md)的完整包和命令。

```python
import asyncio
from tenon_sdk import ServiceError, Session

async def start(config):
    pass  # 初始化私有资源，成功返回后才向宿主申请 ready

async def invoke(request_id, params):
    if (params["service"], params["version"], params["method"]) != ("demo.math", "1.2", "double"):
        raise ServiceError("demo.math.unsupported")
    n = params["arguments"].get("n")
    if type(n) is not int:
        raise ServiceError("demo.math.bad_number")
    return 2 * n

async def main():
    peer = await Session.stdio()
    await peer.run("demo.calculator.main", "0.1.0", start, invoke)

asyncio.run(main())
```

## 会话与生命周期

每个进程只创建一个会话。`run(module, version, start, handler, work=None, close=None)` 校验初始化身份，交付 `instance`、`resources` 和完整依赖快照。`start(config)` 期间已能使用依赖，后续就绪确认之前不接受业务调用。可选的 `work()` 在就绪后启动，应一直工作到 `peer.stopping` 或被取消；提前返回不等于正常停机。收到 `shutdown` 后取消工作和未结束的处理，等待 `close()`，再应答并退出。EOF、协议损坏或写失败不是成功停机。协程须配合取消，在宿主宽限期内清理自己创建的任务和子进程。

## 消费与反向调用

在消费者的 `work()` 协程中，选择一个符合要求的提供者，再调用它的方法。下面的 `peer` 是当前会话；示例中的 `double` 返回 `8`。

```python
binding = peer.select("demo.math", "demo.calculator.main", "1.1")
if binding is None:
    raise ServiceError("demo.app.unavailable")
result = await peer.call(binding, "double", {"n": 4}, timeout_ms=3000)
```

`invoke` 处理期间派生的调用必须传 `parent=request_id`。身份由宿主填入；`caller` 不是业务账号或用户授权。调用者传对象参数，返回值可以是任意协议允许的 JSON 值，包括标量和 `null`。大型原件另用独立数据通道。

## 服务发现与绑定

- `snapshot(service)` 返回当前不可变快照或 `None`。`await peer.services(service)` 向宿主查询并按修订合并；旧响应不能覆盖新通知。`changed` 是合并通知的事件，不是变更日志；先清除事件再读取需要的快照。`select` 只在指定服务、提供者、相同主版本且次版本足够时返回绑定 ID，不自动改投其他实例。
- `snapshot.bindings` 中 `Binding.version` 是服务版本；`provider_version` 是提供者的模块软件版本，`provider_name` 和 `provider_description` 是展示文字。缺省展示文字或旧宿主没有交付的字段为 `None`。不要用展示文字选择提供者，也不要用服务版本填充缺失的软件版本。详见[绑定字段](../protocol/README.md#初始化与服务发现)。

## 异常处理

- 处理器主动抛出 `ServiceError(kind)` 时，仅发送可公开的业务类型，不转发异常正文。调用方捕获 `RpcError`，读取 `code`、`execution` 与可选 `kind`。不可信业务字段不能证明 `not_started`。超时、取消、断连不能推断回滚；SDK 不重试。连接和协议本身失败还可能抛出 I/O 或格式异常，应停止使用该会话。
- 当前最多 128 个出站等待项、16 个并行业务处理；超额调用不进入业务代码。可用 `Session.stdio(busy_type="demo.math.busy")` 选择契约定义的过载错误。未指定时返回框架错误，当前宿主只透传业务错误，调用方可能收到 `invalid_provider_response`。单帧上限包括 LF，最长 1 MiB。调用默认预算 10 秒，允许 1–30000 毫秒；本地额外保留 1 秒等待宿主终态。写入中断后不再续写可能残缺的字节流。

## 可选的单向 Pipe

双方模块在清单中声明 `pipe = true` 并进入 Ready 后，消费者可用已有绑定创建 Pipe。`direction` 始终从**创建者**看：`"send"` 表示消费者写、提供者读，`"receive"` 则相反。`pipe_id` 是一次性标识，放进服务约定的业务参数，`call` 和 `invoke` 用法不变。不要把端点交给其他进程。

下面的 `upload` 方法约定由消费者发送。让调用与写入并行，否则等到写完才发起调用，或等到调用返回才开始写，都可能互相等待。写完关闭写端，提供者才会看到 EOF。

```python
async def upload(peer, binding, chunks):
    with await peer.create_pipe(binding, "send") as pipe:
        async def send():
            try:
                async for chunk in chunks:
                    await pipe.write(chunk)
            finally:
                pipe.close()

        async with asyncio.TaskGroup() as group:
            group.create_task(send())
            reply = group.create_task(peer.call(binding, "upload", {"pipe_id": pipe.pipe_id}))
        return reply.result()

# 提供者在核对服务、版本和方法后，从 invoke 处理器调用：
async def receive_upload(peer, params, consume):
    with await peer.accept_pipe(
        params["arguments"]["pipe_id"], caller=params["caller"],
        service=params["service"], version=params["version"], direction="send",
    ) as pipe:
        while chunk := await pipe.read(65536):
            await consume(chunk)
```

- `accept_pipe` 必须使用本次 `invoke` 的宿主身份、服务和版本，方向由方法契约指定，不从业务参数读取。SDK 在交付端点前逐项比对，不匹配时关闭端点并抛出 `ValueError`。
- `create_pipe` 和 `accept_pipe` 返回 `Pipe`，可传 `timeout=5`（默认秒数，覆盖 RPC 与描述符交付）。Host 在 10 秒后回收未接受的 Pipe；若确定不再交付，创建者可提前 `await peer.cancel_pipe(pipe.pipe_id)`。撤回不替代关闭本地端点，也不能撤销已交付的数据。
- `read(size)` 要求正整数，最多返回 `min(size, 65536)` 字节，`b""` 表示 EOF。`write(data)` 等待空间并写完该缓冲区，返回 `None`。分块传输以限制内存；读写时限另用 `asyncio.timeout` 设置。中断写入可能已有部分数据送出，业务自行约定长度、校验与完成确认，不能把 EOF 或 RPC 成功当成字节完整的证明。
- 已交付的端点由调用者负责，使用 `with`、`async with` 或在 `finally` 中同步 `close()`。SDK 回收未交付的描述符。未启用 Pipe 或未就绪时，Pipe 请求在本地抛出 `RpcError(-32008)`，普通 RPC 不受影响。

## API 速查

| 调用或属性 | 用途 |
| --- | --- |
| `await Session.stdio()` | 用当前进程的标准流创建会话。 |
| `await peer.run(module, version, start, handler, work=None, close=None)` | 驱动初始化、就绪、请求分派和退出。 |
| `peer.instance`、`peer.resources` | 读取本次实例标识和[资源路径](../reference/configuration.md#资源与持久化)。 |
| `peer.snapshot(service)`、`await peer.services(service)` | 前者读本地快照，后者向宿主查询。 |
| `peer.changed`、`peer.stopping` | 等待服务变化或停止信号的异步事件。 |
| `peer.select(service, provider, version)` | 按模块身份和服务版本选择绑定，未找到时返回 `None`。 |
| `await peer.call(binding, method, arguments, parent=…, timeout_ms=…)` | 调用服务。参数是对象，超时按毫秒计。 |
| `await peer.create_pipe(…)`、`await peer.accept_pipe(…)` | 取得本端的 `Pipe`，使用后关闭。 |
| `await peer.cancel_pipe(pipe_id)` | 创建者撤回尚未被领取的端点。 |

## 构建和验收

开发 SDK 本身时，请按[贡献指南](../CONTRIBUTING.md#python-模块端)运行单元测试、宿主互操作和隔离安装检查。
