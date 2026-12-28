# Tenon Protocol 1.0

Tenon Protocol 是宿主与本地模块进程之间的双向通信协议，用于模块初始化、生命周期管理、服务发现和业务调用。宿主负责建立通信通道、识别调用者、执行授权并转发请求。

**开发版参考，协议仍为草案。** 以下字段和限制对应本次检出的 Linux 宿主，不代表任意历史构建或 SDK 都兼容。实现其他语言时，先用[无 SDK 入门](../guide/getting-started.md)核对启动顺序，再对照[双进程示例](../guide/services.md)实现服务交互。

## 传输与消息格式

宿主创建两个单向管道。模块从 stdin 接收，向 stdout 发送，stderr 只写已脱敏的诊断；不得将日志写到协议流。按 [JSON-RPC 2.0](https://www.jsonrpc.org/specification) 的受限子集交换消息。每帧一个 UTF-8 JSON 对象，末尾一个 LF，无 BOM，无未转义物理换行。每帧含 LF 最多 1 MiB，拒绝物理 CR。发送者串行写完整帧并及时刷新。读取者处理拆帧和粘帧，读取时就限制累计字节数，不能等到收齐整行才检查；EOF 和截断不能当作正常回复。

- 每条消息都有 `jsonrpc: "2.0"`。请求含 `id`、`method` 和对象 `params`；不接受批量或位置参数数组。这里只限制协议层，业务参数的对象内部可以有数组。
- 响应引用同一 `id`，且 `result` 与 `error` 恰好二选一。错误对象含整数 `code`、字符串 `message` 和可选 `data`。通知没有 `id`，接收方不得答复；不能将通知当作持久化或操作成功的回执。
- 请求编号为 `1..=9007199254740991`，在同一连接的同一发送方向严格递增，允许跳号；响应不受请求编号顺序约束。编号耗尽时重新建立实例，不回绕。RPC 编号不是跨重试的业务幂等键。业务大整数的无损编码由业务契约规定。

## 并发与请求关联

读写独立，等待一条响应不能阻碍读取反向请求。允许多个在途请求和乱序响应，按连接、方向与编号关联；请求与响应由消息形状区分。转发器分配下游编号，维护上下游映射。每次请求对本地调用方至多有一个终态，超时或取消后清理等待项，迟到响应不能匹配到新请求。

## 协议方法

以下八个方法组成基础协议。传送大文件时另见 [Linux Pipe 1.0](pipe.md)，未启用该扩展的模块不需要处理它的三个方法。

| 方法 | 方向 | 形式 | 前提和效果 |
|---|---|---|---|
| `tenon.initialize` | 宿主 → 模块 | 请求 | 新连接第一步，交付上下文；成功仅表示接受，不能据此发布服务 |
| `tenon.ready` | 模块 → 宿主 | 请求 | 初始化完成，宿主复核状态、权限和必要依赖，通过后整体激活服务 |
| `tenon.services` | 模块 → 宿主 | 请求 | 查询已声明、获准依赖的完整快照；可选空集合法 |
| `tenon.services_changed` | 宿主 → 模块 | 通知 | 交付替代旧集合的完整新快照，不是增量 |
| `tenon.call` | 模块 → 宿主 | 请求 | 消费者指定绑定和业务方法，宿主执行准入检查 |
| `tenon.invoke` | 宿主 → 模块 | 请求 | 对就绪提供者调用具体方法；身份和目标版本由宿主填入 |
| `tenon.cancel` | 双向 | 通知 | 仅请求取消本端此前在本连接发出的一个请求，尽力而为 |
| `tenon.shutdown` | 宿主 → 模块 | 请求 | 要求停止业务、清理并退出，仍须等待实际进程终止 |

初始化时允许使用已交付的有效下游依赖，尚未就绪的提供者不得接受正常业务调用。停止期间只允许必要清理工作，不得绕过授权。模块管理、安装、部署配置修改、用户认证不是这八种方法的特例。

## 初始化与服务发现

`initialize.params` 是宿主发来的启动上下文，按以下顺序使用：

1. 核对 `protocol`、`module.id` 和 `module.version`。`instance` 只代表本次运行，不是可跨重启保存的凭据。
2. 读取 [config 和 resources](../reference/configuration.md)，安装 `dependencies` 中的初始快照。用 `result: {}` 回复初始化请求。模块接受启动参数并不表示服务可用。
3. 完成必要初始化后向宿主发送 `tenon.ready` 请求，参数为 `{}`。收到成功应答后再开始自主业务。不能抢在初始化响应之前发送就绪请求。

以计算器为例，消费者 `demo.calculator.consumer` 请求算术服务 `demo.arithmetic`，声明的最低版本为 `1.1`。提供者 `demo.calculator.main` 支持 `1.2` 和 `2.0`。只有 `1.2` 与要求的主版本相同且次版本足够高，因此本次绑定使用 `1.2`。完整声明见[模块描述示例](../reference/package.md#模块描述示例)。

**绑定的公开字段。** 三个入口 `tenon.initialize` 的依赖快照、`tenon.services` 的结果和 `tenon.services_changed` 的通知都使用下列同一组绑定字段。宿主从当前已获准且就绪的提供者取值，不接受业务进程覆盖。消费者应忽略不认识的绑定字段。

| 字段 | 含义 |
|---|---|
| `id` | 当前消费者连接内的绑定引用；提供者重启后不得复用旧引用 |
| `provider` | 完整 Module ID |
| `version` | 本次匹配的 Service 契约版本；外层依赖的 `version` 是消费者的最低要求 |
| `provider_version` | 提供者 Module 的完整 SemVer，含预发布与构建标识；不是 Package 或服务版本 |
| `provider_name`、`provider_description` | 模块清单中的展示字符串，未声明为 JSON `null`，显式空字符串保留 |

后三个新增字段在旧宿主上可能缺失。不能用服务版本补填未知的软件版本，也不以展示文字、软件版本或包版本决定服务兼容性。元信息只在原有可见范围内交付，不包含实例标识、程序路径、权限、指纹或私有配置。更新前应检查旧清单的展示文字适合公开给消费者，确认旧消费者允许额外字段，并按完整快照复核单帧预算。

下列 JSON 代码块每行是一条独立消息，行尾 LF；方向由上下文标注，不在线上加入额外前缀。路径只表示合成部署示例。

宿主 → 消费者 `initialize`，消费者 → 宿主接受响应，然后消费者发起 `ready`，宿主确认。两个方向可分别使用编号 1。

```jsonl
{"jsonrpc":"2.0","id":1,"method":"tenon.initialize","params":{"protocol":"1.0","module":{"id":"demo.calculator.consumer","version":"1.0.0"},"instance":"r8","config":{},"resources":{"package":"/opt/demo/calculator","data":"/var/lib/demo/consumer","cache":"/var/cache/demo/consumer","runtime":"/run/demo/r8"},"dependencies":[{"service":"demo.arithmetic","version":"1.1","revision":1,"bindings":[{"id":"b17","provider":"demo.calculator.main","version":"1.2","provider_version":"2.0.1","provider_name":null,"provider_description":null}]},{"service":"demo.logging","version":"1.0","revision":1,"bindings":[]}]}}
{"jsonrpc":"2.0","id":1,"result":{}}
{"jsonrpc":"2.0","id":1,"method":"tenon.ready","params":{}}
{"jsonrpc":"2.0","id":1,"result":{}}
```

初始快照包含可选依赖；未获准消费时其绑定为空。主动 `tenon.services` 查询则要求已声明并获准消费：未获准或已撤权返回 `-32003`，有许可但没有就绪提供者返回成功空集。初始化、查询和变更通知都必须装入单帧，不分页或截断。动态更新超限时视图失效，连接会关闭，修复后再启用。

消费者 → 宿主查询，宿主 → 消费者返回快照。修订号在本运行实例的同一依赖内单调增加，旧查询响应不得覆盖较新通知。初始快照与订阅之间不得漏变更。

```jsonl
{"jsonrpc":"2.0","id":2,"method":"tenon.services","params":{"service":"demo.arithmetic"}}
{"jsonrpc":"2.0","id":2,"result":{"revision":1,"bindings":[{"id":"b17","provider":"demo.calculator.main","version":"1.2","provider_version":"2.0.1","provider_name":null,"provider_description":null}]}}
```

## 服务调用

| `tenon.call.params` | 约束 |
| --- | --- |
| `binding` | 当前消费者实例持有的绑定 ID，不是服务名或提供者名 |
| `method` | 非空业务方法名，由服务契约解释 |
| `arguments` | 对象；无参数也传 `{}` |
| `timeout_ms` | 可选，毫秒整数；省略按 30 秒，超出按 30 秒封顶，预算耗尽不再转发 |
| `parent_id` | 处理 `invoke` 时派生的调用填上游请求编号；独立调用省略 |

消费者 → 宿主 → 提供者 → 宿主 → 消费者。宿主核对连接、绑定、生命周期、授权、预算和资源限制；将授权检查与准入登记作为同一状态转换。`caller` 依据真实连接构造，不接受消费者代填；它不是业务用户凭据。提供者根据契约验证参数与业务权限。

```jsonl
{"jsonrpc":"2.0","id":3,"method":"tenon.call","params":{"binding":"b17","method":"add","arguments":{"a":3,"b":5},"timeout_ms":30000}}
{"jsonrpc":"2.0","id":103,"method":"tenon.invoke","params":{"service":"demo.arithmetic","version":"1.2","method":"add","caller":{"module":"demo.calculator.consumer","instance":"r8"},"arguments":{"a":3,"b":5},"timeout_ms":29998}}
{"jsonrpc":"2.0","id":103,"result":8}
{"jsonrpc":"2.0","id":3,"result":8}
```

上例中 `3` 是消费者发给宿主的编号，`103` 是宿主发给提供者的编号。提供者收到的 `timeout_ms` 是剩余预算；回复只引用 `103`，宿主自行恢复 `3`。若需反调，请参见[父请求与超时](#取消与超时)。

另一提供者在本地获准并就绪后，宿主 → 消费者。收到 `tenon.services_changed` 时用新集合整体替换旧集合，不要只做追加。新增候选不改变旧绑定，失效绑定也不会被重定向。

```jsonl
{"jsonrpc":"2.0","method":"tenon.services_changed","params":{"service":"demo.arithmetic","revision":2,"bindings":[{"id":"b17","provider":"demo.calculator.main","version":"1.2","provider_version":"2.0.1","provider_name":null,"provider_description":null},{"id":"b25","provider":"other.math.main","version":"1.1","provider_version":"0.7.0+linux","provider_name":"备用计算器","provider_description":"基础算术"}]}}
```

## 错误与执行状态

先判断是谁报告了错误，再决定怎样恢复。`error.data.execution` 是宿主对执行状态的说明：`not_started` 表示可证明未交付，`unknown` 表示无法确认是否执行。超时、取消、断连或缺少证据时不要假设写入已回滚。宿主不会重试业务调用。

| 编号 | 当前调用方可能看到的含义 | 先检查 |
| --- | --- | --- |
| `-32601` / `-32602` | 方法不存在 / 参数错误 | 控制方法、对象参数和调用方向 |
| `-32603` | 无法按协议转交提供者的错误响应 | 核对业务错误格式，结果可能未知 |
| `-32001` / `-32002` | 服务不可用 / 绑定失效 | 重新核对快照和实例，不擅自改投 |
| `-32003` | 没有许可 | 声明以及双方部署授权 |
| `-32004` / `-32005` | 截止时间已过 / 已取消 | 执行状态及业务回执 |
| `-32006` / `-32007` | 过载 / 模块退出 | 在途数量、队列和实例状态 |
| `-32008` / `-32010` | 状态或父请求无效 / 嵌套过深 | 是否正在停止、父调用是否已结束 |
| `-32020` | 提供者定义的业务错误 | `error.data.type` 的稳定字符串标识 |

提供者只应返回可以公开的错误。当前宿主只透传 `-32020` 且 `data.type` 为字符串的业务错误；不能信任业务端自填的 `execution` 来证明请求没执行。无效帧可以直接导致连接失效，不要依赖一定会收到解析错误响应。下列三行分别是独立的错误示例：

```jsonl
{"jsonrpc":"2.0","id":4,"error":{"code":-32006,"message":"Provider overloaded","data":{"execution":"not_started"}}}
{"jsonrpc":"2.0","id":5,"error":{"code":-32004,"message":"Deadline exceeded","data":{"execution":"unknown"}}}
{"jsonrpc":"2.0","id":6,"error":{"code":-32020,"message":"Service error","data":{"type":"demo.arithmetic.out_of_range"}}}
```

## 取消与超时

从宿主完整收帧开始计时，排队、准入、传输和嵌套都消耗预算。宿主按实际连接复核双方许可、绑定和就绪状态，然后登记调用。撤权不主动取消此前已准入的 RPC，后续派生调用仍逐次检查。宿主转发前重新计算剩余预算。

例如，处理上面的 `invoke` 时需要下游服务，提供者在自己的 `tenon.call.params` 中填写 `parent_id: 103`，不是 `3`。派生请求准入时父调用必须仍然有效，不能拿已经结束的请求编号另开工作。有效期取父调用剩余时间和本次请求预算中更短的一方；父编号不能跨实例使用。

取消用 `tenon.cancel` 通知，引用发送方先前发出的请求编号。宿主沿调用映射尽力传播取消。通知没有应答，也不是回滚保证。迟到的响应不能分配给另一条请求。

## 背压与资源限制

| 范围 | 当前宿主限制 |
| --- | --- |
| 每连接 | 16 项接收队列、64 项发送队列；其中 8 项发送位置留给非 `invoke` 消息 |
| 在途调用 | 单实例参与至多 128 项，整个宿主至多 1024 项，含首层最多 8 层 |
| 时间 | 普通调用至多 30 秒；默认启动预算 30 秒，退出宽限 10 秒；单帧实际写入另限 10 秒，显式配置[启动时限](../reference/runtime.md#启动时限)时仅 `tenon.initialize` 改用剩余启动预算 |

写入中断或超时时终止这条流，不要在半帧后继续拼接。为响应、取消和停止保留处理能力；不要用长计算占据唯一的消息读取循环。当前宿主丢弃模块 stderr，不要用它作为业务回执。

## 关闭与退出

停止时先摘除服务并有限排空，模块收到 `shutdown` 后停止自主工作、保存必要状态、清理派生进程、答复并退出。宿主仍须回收进程。模块收到 stdin EOF 时应自行有界退出。

下行示例分别表示宿主尝试取消另一个尚未结束的请求 104，及随后要求退出；取消通知没有独立响应，不能用它替代原请求的终态。

```jsonl
{"jsonrpc":"2.0","method":"tenon.cancel","params":{"id":104}}
{"jsonrpc":"2.0","id":105,"method":"tenon.shutdown","params":{"reason":"disabled","timeout_ms":10000}}
{"jsonrpc":"2.0","id":105,"result":{}}
```

## 大型数据传输

普通 RPC 只传控制信息和小型结构化参数结果，不传大型 Base64 原件。需要直接传输字节时，双方可显式启用 [Linux Pipe 1.0](pipe.md)，在八个基础方法之外使用 `tenon.pipe.create`、`tenon.pipe.accept`、`tenon.pipe.cancel`。不延长 RPC 预算，不引入通用远程对象。
