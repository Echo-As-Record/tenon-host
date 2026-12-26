# Tenon Python 模块 SDK

这是 [Tenon Protocol 1.0](../../docs/protocol/README.md) 的模块端候选实现，适用于 Linux、Python 3.11+ 和 asyncio。宿主仍是 Rust 程序。`0.1.0.dev0` 是开发版本，不是已发布的 PyPI 包，也不表示 Python API 已冻结。宿主无需安装 SDK。

## 从提供者开始

在模块进程内，stdin 和 stdout 专用于协议。不要向 stdout 打印日志。下面的无依赖提供者假定软件包清单已声明同名模块、版本和 `demo.math` 服务；安装、启用及授权仍由[管理流程](../../docs/developer/delivery.md)完成。需要一起运行两个进程时，可直接使用[计算器实战](../../docs/developer/services.md)的完整包和命令。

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

每个进程只创建一个会话。`run(module, version, start, handler, work=None, close=None)` 校验初始化身份，交付 `instance`、`resources` 和完整依赖快照。`start(config)` 期间已能使用依赖，后续就绪确认之前不接受业务调用。可选的 `work()` 在就绪后启动，应一直工作到 `peer.stopping` 或被取消；提前返回不等于正常停机。收到 `shutdown` 后取消工作和未结束的处理，等待 `close()`，再应答并退出。EOF、协议损坏或写失败不是成功停机。协程须配合取消，在宿主宽限期内清理自己创建的任务和子进程。

## 消费与反向调用

```python
binding = peer.select("demo.math", "demo.calculator.main", "1.1")
if binding is None:
    raise ServiceError("demo.app.unavailable")
result = await peer.call(binding, "double", {"n": 4}, timeout_ms=3000)
```

- `snapshot(service)` 返回当前不可变快照或 `None`。`await peer.services(service)` 向宿主查询并按修订合并；旧响应不能覆盖新通知。`changed` 是合并通知的事件，不是变更日志；先清除事件再读取需要的快照。`select` 只在指定服务、提供者、相同主版本且次版本足够时返回绑定 ID，不自动改投其他实例。
- `snapshot.bindings` 中 `Binding.version` 是服务版本；`provider_version` 是提供者的模块软件版本，`provider_name` 和 `provider_description` 是展示文字。缺省展示文字或旧宿主没有交付的字段为 `None`。不要用展示文字选择提供者，也不要用服务版本填充缺失的软件版本。详见[绑定字段](../../docs/protocol/README.md#初始化与服务发现)。
- `invoke` 处理期间派生的调用必须传 `parent=request_id`。身份由宿主填入；`caller` 不是业务账号或用户授权。调用者传对象参数，返回值可以是任意协议允许的 JSON 值，包括标量和 `null`。大型原件另用独立数据通道。
- 处理器主动抛出 `ServiceError(kind)` 时，仅发送可公开的业务类型，不转发异常正文。调用方捕获 `RpcError`，读取 `code`、`execution` 与可选 `kind`。不可信业务字段不能证明 `not_started`。超时、取消、断连不能推断回滚；SDK 不重试。连接和协议本身失败还可能抛出 I/O 或格式异常，应停止使用该会话。
- 当前最多 128 个出站等待项、16 个并行业务处理；超额调用不进入业务代码。可用 `Session.stdio(busy_type="demo.math.busy")` 选择契约定义的过载错误。未指定时返回框架错误，当前宿主只透传业务错误，调用方可能收到 `invalid_provider_response`。单帧上限包括 LF，最长 1 MiB。调用默认预算 10 秒，允许 1–30000 毫秒；本地额外保留 1 秒等待宿主终态。写入中断后不再续写可能残缺的字节流。

## 构建和验收

在仓库根执行，输出目录应为新建的临时目录。无需发布到公共索引。

```sh
python3 -B -W error -m unittest discover -s sdk/python -v
cargo test --locked --test python_sdk
cmp LICENSE sdk/python/LICENSE
uv build --out-dir "$OUT/dist" sdk/python
uv venv --python 3.11 "$OUT/venv"
uv pip install --no-index --python "$OUT/venv/bin/python" "$OUT"/dist/*.whl
"$OUT/venv/bin/python" -I -c 'from tenon_sdk import Session, RpcError, ServiceError'
```

普通应用可以安装 wheel。禁用 `site` 的模块可在构建时从固定修订或已验证的 wheel 提取 [单文件实现](tenon_sdk/__init__.py)，作为 `tenon_sdk.py` 与[许可证](LICENSE)一起装配到私有交付物。不要在模块启动时下载依赖。应用的包白名单、身份、签发或业务错误映射不属于 SDK。

[单元测试](test_tenon_sdk.py)验证协议和异步边界；[宿主测试](../../tests/python_sdk.rs)在临时目录启动两个[独立进程](../../tests/fixtures/sdk_module.py)，验证发现、版本、乱序结果、业务错误、超时恢复和正常关闭。测试不需要外部应用、凭据或现有实例。
