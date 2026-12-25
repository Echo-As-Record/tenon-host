# Tenon Protocol 1.0 草案

Tenon Protocol 是宿主与本地模块进程之间的双向通信协议，用于模块初始化、生命周期管理、服务发现和业务调用。宿主负责建立通信通道、识别调用者、执行授权并转发请求。

**状态：草案，阶段范围见项目首页。** 本文确定职责与交互语义；示例字段、错误编号与默认上限尚待互操作测试固定，不代表已发布的 SDK。

## 传输与消息格式

宿主创建两个单向管道。模块从 stdin 接收，向 stdout 发送，stderr 只写已脱敏的诊断；不得将日志写到协议流。按 [JSON-RPC 2.0](https://www.jsonrpc.org/specification) 的受限子集交换消息。每帧一个 UTF-8 JSON 对象，末尾一个 LF，无 BOM，无未转义物理换行。发送者串行写完整帧并及时刷新。读取者处理拆帧和粘帧，读取时就限制累计字节数，不能等到收齐整行才检查；EOF 和截断不能当作正常回复。

- 每条消息都有 `jsonrpc: "2.0"`。请求含 `id`、`method` 和对象 `params`；不接受批量或位置参数数组。这里只限制协议层，业务参数的对象内部可以有数组。
- 响应引用同一 `id`，且 `result` 与 `error` 恰好二选一。通知没有 `id`，接收方不得答复；不能将通知当作持久化或操作成功的回执。
- 请求编号为 `1..=9007199254740991`，在同一连接的同一发送方向严格递增，允许跳号；响应不受请求编号顺序约束。编号耗尽时重新建立实例，不回绕。RPC 编号不是跨重试的业务幂等键。业务大整数的无损编码由业务契约规定。

## 并发与请求关联

读写独立，等待一条响应不能阻碍读取反向请求。允许多个在途请求和乱序响应，按连接、方向与编号关联；请求与响应由消息形状区分。转发器分配下游编号，维护上下游映射。每次请求对本地调用方至多有一个终态，超时或取消后清理等待项，迟到响应不能匹配到新请求。

## 协议方法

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

以计算器为例，消费者 `demo.calculator.consumer` 请求算术服务 `demo.arithmetic`，声明的最低版本为 `1.1`。提供者 `demo.calculator.main` 支持 `1.2` 和 `2.0`。只有 `1.2` 与要求的主版本相同且次版本足够高，因此本次绑定使用 `1.2`。完整声明见[模块描述示例](../architecture/model.md#模块描述示例)。

**绑定的公开字段（T1 候选）。** 三个入口 `tenon.initialize` 的依赖快照、`tenon.services` 的结果和 `tenon.services_changed` 的通知都使用下列同一组绑定字段。宿主从当前已获准且就绪的提供者取值，不接受业务进程覆盖。消费者应忽略不认识的绑定字段。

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

**快照超限**：初始化、查询响应和变更通知都受单帧上限约束，按整条消息计入配置、资源和绑定等字段。静态可判定的超限应在启动前拒绝。运行中因超限无法交付完整快照时，宿主必须明确报告资源超限，让受影响的连接重新同步或失效；不得静默截断候选、继续把旧快照当作最新状态或阻塞无关模块。MVP 不引入分页、分片或增量快照，具体上限和恢复流程留待 M4、M6 验证。

消费者 → 宿主查询，宿主 → 消费者返回快照。修订号在本运行实例的同一依赖内单调增加，旧查询响应不得覆盖较新通知。初始快照与订阅之间不得漏变更。

```jsonl
{"jsonrpc":"2.0","id":2,"method":"tenon.services","params":{"service":"demo.arithmetic"}}
{"jsonrpc":"2.0","id":2,"result":{"revision":1,"bindings":[{"id":"b17","provider":"demo.calculator.main","version":"1.2","provider_version":"2.0.1","provider_name":null,"provider_description":null}]}}
```

## 服务调用

消费者 → 宿主 → 提供者 → 宿主 → 消费者。宿主核对连接、绑定、生命周期、授权、预算和资源限制；将授权检查与准入登记作为同一状态转换。`caller` 依据真实连接构造，不接受消费者代填；它不是业务用户凭据。提供者根据契约验证参数与业务权限。

```jsonl
{"jsonrpc":"2.0","id":3,"method":"tenon.call","params":{"binding":"b17","method":"add","arguments":{"a":3,"b":5},"timeout_ms":30000}}
{"jsonrpc":"2.0","id":103,"method":"tenon.invoke","params":{"service":"demo.arithmetic","version":"1.2","method":"add","caller":{"module":"demo.calculator.consumer","instance":"r8"},"arguments":{"a":3,"b":5},"timeout_ms":29998}}
{"jsonrpc":"2.0","id":103,"result":8}
{"jsonrpc":"2.0","id":3,"result":8}
```

另一提供者在本地获准并就绪后，宿主 → 消费者。新增候选不改变旧绑定。

```jsonl
{"jsonrpc":"2.0","method":"tenon.services_changed","params":{"service":"demo.arithmetic","revision":2,"bindings":[{"id":"b17","provider":"demo.calculator.main","version":"1.2","provider_version":"2.0.1","provider_name":null,"provider_description":null},{"id":"b25","provider":"other.math.main","version":"1.1","provider_version":"0.7.0+linux","provider_name":"备用计算器","provider_description":"基础算术"}]}}
```

## 错误与执行状态

| 层次 | 建议编号 | 说明 |
|---|---|---|
| JSON-RPC | `-32700`, `-32600` 至 `-32603` | 解析失败、非法请求、控制方法不存在、参数无效、内部错误 |
| Tenon | `-32001` 至 `-32005` | 依次为 `service_unavailable`、`invalid_binding`、`permission_denied`、`deadline_exceeded`、`cancelled` |
| Tenon | `-32006` 至 `-32010` | 依次为 `overloaded`、`module_exited`、`invalid_state`、`protocol_incompatible`、`call_depth_exceeded` |
| 业务契约 | `-32020` | `error.data.type` 携带服务定义的稳定错误标识，不在内核枚举业务错误 |

在能证明未交付时才可声明 `not_started`；已转发但无法确认结果时为 `unknown`，不可推断失败或回滚。框架不自动重试业务 RPC。正常业务拒绝和无法确认执行结果的通信故障应明确区分。示例为独立的错误响应：

```jsonl
{"jsonrpc":"2.0","id":4,"error":{"code":-32006,"message":"Provider overloaded","data":{"execution":"not_started"}}}
{"jsonrpc":"2.0","id":5,"error":{"code":-32004,"message":"Deadline exceeded","data":{"execution":"unknown"}}}
{"jsonrpc":"2.0","id":6,"error":{"code":-32020,"message":"Service error","data":{"type":"demo.arithmetic.out_of_range"}}}
```

## 取消与超时

使用单调时钟和有限截止时间，覆盖排队、写入、读取和嵌套请求，转发只给剩余预算。取消应按本连接请求映射传播，不保证撤销已执行操作。权限撤销不等于主动取消在途 RPC。

## 背压与资源限制

每个模块限制队列、累计字节、在途和派生任务；另设宿主总预算。过载时明确拒绝，不能阻塞其他健康模块。为响应、取消与停止保留发送能力。初始建议：每帧 1 MiB、每模块 128 在途、64 项待发送、嵌套深度 8、普通调用和启动各 30 s、退出宽限 10 s。它们是待压测的默认值，不是不可调的线格式常量。

## 关闭与退出

停止时先摘除服务并有限排空，模块收到 `shutdown` 后停止自主工作、保存必要状态、清理派生进程、答复并退出。宿主仍须回收进程。模块收到 stdin EOF 时应自行有界退出。

下行示例分别表示宿主尝试取消另一个尚未结束的请求 104，及随后要求退出；取消通知没有独立响应，不能用它替代原请求的终态。

```jsonl
{"jsonrpc":"2.0","method":"tenon.cancel","params":{"id":104}}
{"jsonrpc":"2.0","id":105,"method":"tenon.shutdown","params":{"reason":"disabled","timeout_ms":10000}}
{"jsonrpc":"2.0","id":105,"result":{}}
```

## 大型数据传输

只传控制信息和小型结构化参数结果。不传大型 Base64 原件，不支持无限流及通用远程对象。业务可用受控的独立数据通道，单独验证读写权限、身份和完整性。

## 待确定事项

落地前还需固定 TOML 到 JSON 的无损值域、嵌套调用上下文如何关联、错误数据校验、失步恢复和各状态允许的精确消息集合。参见[验收路线](../roadmap.md)。

## 实现约束

M4 固定 1.0 连接的单帧限制为 1 MiB（含 LF），拒绝物理 CR。每个方向请求编号严格递增，响应可乱序。无效帧令连接失效。每连接接收队列 16 项、发送队列 64 项，其中最后 8 项保留给非 invoke 消息。启动前对完整 initialize 编码检查。stderr 暂丢弃，避免未经脱敏的日志进入诊断。

M6 的每个消费者实例维护独立视图。初始依赖和订阅在同一宿主事件中建立。初始快照列出已声明的可选项，未授权时只有空绑定。主动查询只允许已声明且有消费许可的服务：未获准或已撤权返回 `-32003 permission_denied`，已获准但没有可用提供者返回成功空集。授权变更将递增修订并通知新的完整集合，撤权时清空旧绑定。动态整帧超限会使视图失效，宿主记录失败并关闭该连接，需修复资源规模后重新启用。

M7 在单个宿主事件内按实际连接检查双向许可、发布状态和绑定，再登记调用。每实例最多参与 128 个在途调用，宿主合计 1024 个，截止时间最长 30 秒。派生调用必须在 params.parent_id 携带仍有效的上游 invoke 编号，继承剩余预算，深度最多 8 层。依赖可信模块如实标注。从完整收帧记单调时间，等待接收队列、准入和发送都消耗预算。准入前过期不转发，返回 `deadline_exceeded` 和 `execution=not_started`；入队后过期不保证执行状态。写前复算剩余时间。单帧实际写入另有 10 秒上限；写失败或超时就终止这条字节流并上报，绝不在半帧后继续拼接下一帧。撤权后不再准入旧绑定，必要依赖丢失时只限时排空已准入调用。
