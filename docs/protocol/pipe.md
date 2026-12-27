# Linux Pipe 1.0：把大文件留在 RPC 之外

[Tenon Protocol 1.0](README.md) 的可选扩展。消费者通过现有 Binding 创建一条单向匿名管道，借普通业务 RPC 传递不透明引用，只有该提供者实例能领取另一端。宿主只交付端点；它既不转发正文，也不解释文件路径、长度、格式或业务回执。

## 先跑一次下载

[示例包](../../examples/pipe/package.toml)的[两个 Python 进程](../../examples/pipe/transfer.py)仅用标准库。消费者收到普通 RPC 响应后继续读取 **2 MiB** 合成数据，校验实际长度与 SHA-256。可直接运行 `cargo test --locked --test pipes documented_no_sdk`。手工体验：从仓库根目录在 Linux 上构建，使用全新的临时运行根。

```bash
cargo build --locked --release
ROOT=$(mktemp -d)
demo() { "$PWD/target/release/tenon" --root "${ROOT:?}" "$@"; }
demo inspect "$PWD/examples/pipe"
```

审阅清单和脚本后，输入上一步输出的完整 `sha256-v1:…` 指纹。只授权演示服务的双方。

```bash
read -r -p '已核对的指纹：' FP
demo install "$PWD/examples/pipe" --approve --expected-fingerprint "${FP:?}"
demo grant demo.pipe.source provide demo.bytes
demo grant demo.pipe.client consume demo.bytes
demo enable demo.pipe.source
demo enable demo.pipe.client
demo run
```

两端就绪并完成一次传输后按 Ctrl+C，检查 `$ROOT/data/demo.pipe.client/received.txt`。预期内容为 `2097152 91d3beb88a9b2f778a6c44a1c53b63d3c79931845a9aef84b3fb414610bd1938`。检查完仅清理本次临时运行根。此例只演示一次串行下载，实际并发、取消、乱序及背压处理见 [Python SDK](../../sdk/python/README.md#可选的单向-pipe)。

## 显式启用

- 消费者与提供者分别在自己的 `[[modules]]` 中声明 `pipe = true`。这是传输能力，不是新许可。仍要求原有的服务依赖、版本匹配和双方服务许可。双方都进入 Ready 后才能使用。发现绑定可用不等于对端支持 Pipe。
- 未声明时不增加 FD 或初始化字段，`call`/`invoke`、普通帧上限和超时不变。清单格式仍是 1，进程协议仍精确指定 `1.0`。旧宿主不认识 `pipe` 字段（即使显式写 `false`），先更新宿主再启用新包，回退时先换回不含此字段的包。直接构造 Rust `ModuleManifest` 的库用户需补 `pipe: false` 或 `true`。
- 启用时 `tenon.initialize.params` 额外包含 `"pipe":{"version":"1.0","fd":7}`。`fd` 是**当前模块进程已继承**的专用 `AF_UNIX/SOCK_SEQPACKET` 端点（整数 ≥ 3，不能假设固定为 7）。入口和启动器须保留它直到交给模块，立即恢复 `FD_CLOEXEC`，不要转交子进程。若要求 Pipe 但初始化信息缺失、版本不匹配或通道失效，不能假装已开通。需要 `recvmsg` 与 `SCM_RIGHTS`；只有普通文件读写 API 不够，原有 Node.js 普通 RPC 不受影响。

## 调用与交付

三个方法都是模块向宿主发出的**请求**，只接受表列参数。`direction` 始终相对于创建者：`send` 保留写端，`receive` 保留读端。双向或多路分别创建，不承诺多条原子建立。`pipe_id` 是一次性不透明字符串，不能从名称、PID 或 RPC 编号推算。

| 方法 | params | 成功结果及效果 |
|---|---|---|
| `tenon.pipe.create` | `binding`、`direction` | `{pipe_id}` 及创建者端点。宿主核实当前消费者视图、提供者实例与双方许可，暂存另一端。 |
| `tenon.pipe.accept` | `pipe_id` | `{pipe_id,caller,service,version,direction}` 及另一端。只允许原提供者运行实例领取一次；复核创建实例、原绑定与双方许可。 |
| `tenon.pipe.cancel` | `pipe_id` | `{}`，仅创建者实例可撤回尚未领取的端点。不会收到新 FD，仍须自行关闭本地端点。 |

例如 `demo.pipe.client` 请求 `demo.pipe.source` 提供文件。以下编号分属各自连接和方向，`b17`、`p1`、`r8` 只是示意。先是消费者与宿主：

```jsonl
{"jsonrpc":"2.0","id":2,"method":"tenon.pipe.create","params":{"binding":"b17","direction":"receive"}}
{"jsonrpc":"2.0","id":2,"result":{"pipe_id":"p1"}}
{"jsonrpc":"2.0","id":3,"method":"tenon.call","params":{"binding":"b17","method":"download","arguments":{"pipe_id":"p1"}}}
```

提供者收到 `tenon.invoke`，在同一连接向宿主发起领取请求。这里 `id:2` 指提供者自己的请求，不是此次 `invoke` 编号。

```jsonl
{"jsonrpc":"2.0","id":91,"method":"tenon.invoke","params":{"caller":{"module":"demo.pipe.client","instance":"r8"},"service":"demo.bytes","version":"1.0","method":"download","arguments":{"pipe_id":"p1"},"timeout_ms":29000}}
{"jsonrpc":"2.0","id":2,"method":"tenon.pipe.accept","params":{"pipe_id":"p1"}}
{"jsonrpc":"2.0","id":2,"result":{"pipe_id":"p1","caller":{"module":"demo.pipe.client","instance":"r8"},"service":"demo.bytes","version":"1.0","direction":"receive"}}
```

在使用端点前，提供者必须对照真实 `invoke` 核对 `caller`（含实例）、服务、版本、引用以及方法约定的方向。不能把业务参数当作调用身份。宿主不解析 `arguments`，也不将一个引用自动绑定到某次调用、用户或文件；业务方仍负责对象授权、用途和有效期。不要在日志里记录可用引用。

### FD 报文

每个成功的 `create` 或 `accept` 均有两部分：标准输出请求在标准输入收到的 JSON 成功响应，以及独立通道上的**一条** `SOCK_SEQPACKET` 消息。两者谁先被读到都可以。

- 普通载荷恰好 8 字节：本端发出的该控制请求的 `id`，无符号大端整数。仅对应本次连接，不是 `pipe_id`。辅助数据为一个 `SOL_SOCKET / SCM_RIGHTS`，携带一个 Linux `int` FD。不要用普通 `read` 读取此通道，否则会丢失辅助数据。
- 先登记等待项再发送请求。用 `recvmsg(MSG_CMSG_CLOEXEC)` 接收，预留 `CMSG_SPACE(sizeof(int))`；拒绝 `MSG_TRUNC`、`MSG_CTRUNC`、数量不符及错误方向，关闭随包收到的全部无效、多余、重复或迟到的 FD。两部分都匹配才交给业务代码；超时、取消、错误、断线时清理等待项和未交付的本地副本。
- 数据 FD 为非阻塞单向字节流，不含帧头；按可读/可写事件处理短读、短写和背压，不阻塞控制面。关闭读端后写端可能收到 `EPIPE`，原生模块应处理 `SIGPIPE`。所有写端副本关闭且已读完缓存才出现 EOF。发送端和接收端应独立设置 I/O 时限。

### 生命周期与失败

- Host 只保管未领取端点。`create` 成功后应尽快把引用交给对方；业务调用失败且确定不再使用时，主动 `pipe.cancel`。`tenon.cancel` 只处理原 RPC，不隐式撤销 Pipe。接收方不要等发送方写完整个大文件才开始读，否则可能相互等待。
- 未领取时限从宿主创建时起 10 秒，届满不可领取，在下次宿主事件轮询清理。原绑定失效、撤销服务许可、模块停止或退出也清除待领端点；重新授权或重启不恢复。领取和撤销由宿主串行处理，以提供者端点成功 `sendmsg` 为交付边界，两个操作至多一个成功。
- 交付后宿主释放端点副本，普通撤权只阻止后续准入，不强制中断已有管道；RPC 返回也不关闭它。双方负责关闭、处理实例退出、长度限制、完整性和业务成功确认。**EOF、领取成功或 RPC 成功都不证明文件传完，更不证明业务成功。** 超时或回执丢失不能推断未交付或自动重试。
- 当前最多 128 个待领端点，单实例作为任一方合计最多 16 个。每个创建实例滚动 1 秒内最多 64 次通过准入和待领配额的创建尝试。已交付的 FD 不计入待领表，不保证宿主能限制其总数。通道拥塞时宿主不阻塞等待读取。
- 错误复用[框架错误](README.md#错误与执行状态)：`-32602` 参数或方向错误，`-32008` 未就绪或未启用，`-32002` 绑定/引用失效、非指定实例或已领取，`-32001` 服务不可用，`-32003` 缺少服务许可，`-32006` 配额、资源或端点交付失败。旧绑定可能在撤权时已移除。收到明确拒绝不同于响应丢失；不要把该控制操作的 `not_started` 推广到其他业务操作。

[宿主集成测试](../../tests/pipes.rs)覆盖真实跨进程传输、旧模块、领取与撤销、实例失效、超时、并发和示例；[SDK 测试](../../sdk/python/test_pipe.py)覆盖两通道乱序、异常消息与清理。宿主运行受信任模块，Pipe 不是沙箱。
