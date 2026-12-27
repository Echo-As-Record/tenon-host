//! 单连接传输。按方向递增编号，读写任务不等待业务响应。
use crate::deployment::{Launch, invalid};
use crate::pipe::Channel;
use serde_json::{Value, json};
use std::{
    io,
    os::fd::{AsRawFd, BorrowedFd},
    process::Stdio,
    time::Duration,
};
use tokio::time::{Instant, timeout_at};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
    task::JoinHandle,
};

pub const LIMIT: usize = 1024 * 1024;
const MAX: u64 = 9007199254740991;

fn validate(v: &Value) -> io::Result<()> {
    let id = v.get("id");
    if v["jsonrpc"] != "2.0" || id.is_some_and(|i| !matches!(i.as_u64(), Some(1..=MAX))) {
        return Err(invalid("invalid envelope"));
    }
    let result = v.get("result").is_some();
    let error = v.get("error");
    if let Some(m) = v.get("method") {
        if m.as_str().is_none_or(str::is_empty)
            || !v["params"].is_object()
            || result
            || error.is_some()
        {
            return Err(invalid("invalid request"));
        }
    } else if id.is_none()
        || v.get("params").is_some()
        || result == error.is_some()
        || error.is_some_and(|e| !e["code"].is_i64() || !e["message"].is_string())
    {
        return Err(invalid("invalid response"));
    }
    Ok(())
}

pub fn encode(v: &Value) -> io::Result<Vec<u8>> {
    validate(v)?;
    let mut bytes = serde_json::to_vec(v)?;
    if bytes.len() >= LIMIT {
        return Err(invalid("frame exceeds 1 MiB"));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

pub async fn read(input: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Value> {
    let mut bytes = Vec::new();
    loop {
        let chunk = input.fill_buf().await?;
        if chunk.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let end = chunk.iter().position(|&b| b == b'\n');
        let n = end.unwrap_or(chunk.len());
        if bytes.len() + n >= LIMIT || chunk[..n].contains(&b'\r') {
            return Err(invalid("invalid or oversized frame"));
        }
        bytes.extend_from_slice(&chunk[..n]);
        input.consume(n + usize::from(end.is_some()));
        if end.is_some() {
            let value = serde_json::from_slice(&bytes).map_err(|_| invalid("invalid JSON"))?;
            validate(&value)?;
            return Ok(value);
        }
    }
}

enum Frame {
    Encoded(Vec<u8>),
    Invoke(Value, tokio::time::Instant),
}
/// 完整收帧后、等待接收队列空位前的单调时刻。
#[derive(Debug)]
pub struct Incoming {
    pub received_at: Instant,
    pub value: Value,
}
impl std::ops::Deref for Incoming {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.value
    }
}

pub struct Peer {
    pub child: Child,
    launch: Launch,
    channel: Option<Channel>,
    pub incoming: mpsc::Receiver<io::Result<Incoming>>,
    outgoing: mpsc::Sender<Frame>,
    tasks: [JoinHandle<()>; 2],
    next: u64,
}

impl Peer {
    pub fn spawn(launch: Launch) -> io::Result<Self> {
        Self::spawn_with_init_deadline(launch, None)
    }
    pub(crate) fn spawn_with_init_deadline(
        launch: Launch,
        deadline: Option<Instant>,
    ) -> io::Result<Self> {
        Self::spawn_timed(launch, Duration::from_secs(10), deadline)
    }
    pub fn spawn_with_write_timeout(launch: Launch, write_timeout: Duration) -> io::Result<Self> {
        Self::spawn_timed(launch, write_timeout, None)
    }
    fn spawn_timed(
        mut launch: Launch,
        write_timeout: Duration,
        mut init_deadline: Option<Instant>,
    ) -> io::Result<Self> {
        if launch.context()["protocol"] != "1.0" {
            return Err(invalid("unsupported protocol"));
        }
        let (channel, child_channel) = if launch.pipe {
            let (host, child) = Channel::new()?;
            launch.params["pipe"] = json!({"version":"1.0", "fd":child.as_raw_fd()});
            (Some(host), Some(child))
        } else {
            (None, None)
        };
        let init = encode(
            &json!({"jsonrpc":"2.0","method":"tenon.initialize","params":launch.context(),"id":1}),
        )?;
        let prepared = launch.command();
        let mut cmd = Command::new(prepared.get_program());
        cmd.args(prepared.get_args())
            .current_dir(prepared.get_current_dir().unwrap())
            .env_clear()
            .envs(prepared.get_envs().filter_map(|(k, v)| v.map(|v| (k, v))))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .process_group(0);
        let child_fd = child_channel.as_ref().map(AsRawFd::as_raw_fd);
        // SAFETY: fork 后仅执行 Linux 系统调用，保留 exec 错误管道至 exec。
        unsafe {
            cmd.pre_exec(move || {
                if libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                // 仅为这个子进程保留唯一的扩展通道。父进程和其它模块不清除 CLOEXEC。
                if let Some(fd) = child_fd
                    && libc::fcntl(fd, libc::F_SETFD, 0) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        drop(child_channel);
        let mut input = BufReader::new(child.stdout.take().unwrap());
        let mut output = child.stdin.take().unwrap();
        let (tx, incoming) = mpsc::channel(16);
        let (outgoing, mut rx) = mpsc::channel::<Frame>(64);
        let failed = tx.clone();
        let reader = tokio::spawn(async move {
            let mut last = 0;
            loop {
                let msg = read(&mut input).await.and_then(|v| {
                    if v.get("method").is_some()
                        && let Some(id) = v["id"].as_u64()
                    {
                        if id <= last {
                            return Err(invalid("request ids must increase"));
                        }
                        last = id;
                    }
                    Ok(Incoming {
                        received_at: Instant::now(),
                        value: v,
                    })
                });
                let done = msg.is_err();
                if tx.send(msg).await.is_err() || done {
                    break;
                }
            }
        });
        let writer = tokio::spawn(async move {
            while let Some(frame) = rx.recv().await {
                let bytes = match frame {
                    Frame::Encoded(bytes) => bytes,
                    Frame::Invoke(mut message, deadline) => {
                        let remaining = deadline
                            .saturating_duration_since(tokio::time::Instant::now())
                            .as_millis();
                        if remaining == 0 {
                            continue;
                        }
                        message["params"]["timeout_ms"] = json!(remaining);
                        match encode(&message) {
                            Ok(bytes) => bytes,
                            Err(e) => {
                                let _ = failed.send(Err(e)).await;
                                break;
                            }
                        }
                    }
                };
                // 初始化始终最先入队；只有这一帧可使用显式启动预算的剩余时间。
                let end = init_deadline
                    .take()
                    .unwrap_or_else(|| Instant::now() + write_timeout);
                let error = match timeout_at(end, output.write_all(&bytes)).await {
                    Ok(Ok(())) => continue,
                    Ok(Err(e)) => e,
                    Err(_) => io::Error::new(io::ErrorKind::TimedOut, "RPC frame write timed out"),
                };
                // 可能已写出半帧，不能再写下一帧。先关闭管道，再等待上层消费错误。
                drop(rx);
                drop(output);
                let _ = failed.send(Err(error)).await;
                return;
            }
        });
        outgoing
            .try_send(Frame::Encoded(init))
            .map_err(|_| invalid("closed pipe"))?;
        Ok(Self {
            child,
            launch,
            channel,
            incoming,
            outgoing,
            tasks: [reader, writer],
            next: 2,
        })
    }
    pub(crate) fn supports_pipe(&self) -> bool {
        self.channel.is_some()
    }

    /// 预留成功回执的队列槽位。完成端点交付或撤回后，才能发布回执。
    pub(crate) fn reserve_reply(&self, reply: &Value) -> io::Result<impl FnOnce() + '_> {
        let data = encode(reply)?;
        let slot = self
            .outgoing
            .try_reserve()
            .map_err(|_| io::ErrorKind::WouldBlock)?;
        Ok(move || slot.send(Frame::Encoded(data)))
    }
    pub(crate) fn send_pipe(&self, id: u64, reply: &Value, end: BorrowedFd<'_>) -> io::Result<()> {
        let channel = self
            .channel
            .as_ref()
            .ok_or_else(|| invalid("pipe not enabled"))?;
        let confirm = self.reserve_reply(reply)?;
        channel.deliver(id, end)?;
        confirm();
        Ok(())
    }
    pub fn instance(&self) -> &str {
        self.launch.params["instance"].as_str().unwrap()
    }
    pub fn send(&self, message: &Value) -> io::Result<()> {
        self.outgoing
            .try_send(Frame::Encoded(encode(message)?))
            .map_err(|_| io::ErrorKind::WouldBlock.into())
    }
    pub fn request(&mut self, method: &str, params: Value) -> io::Result<u64> {
        self.request_before(method, params, None)
    }
    pub(crate) fn request_before(
        &mut self,
        method: &str,
        params: Value,
        deadline: Option<Instant>,
    ) -> io::Result<u64> {
        if self.outgoing.capacity() <= 8 && method == "tenon.invoke" {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let id = self.next;
        let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if method == "tenon.invoke" {
            let ms = message["params"]["timeout_ms"]
                .as_u64()
                .filter(|n| *n <= 30000)
                .ok_or(invalid("invalid timeout"))?;
            let end = tokio::time::Instant::now() + std::time::Duration::from_millis(ms);
            encode(&message)?;
            self.outgoing
                .try_send(Frame::Invoke(message, deadline.map_or(end, |d| d.min(end))))
                .map_err(|_| io::ErrorKind::WouldBlock)?;
        } else {
            self.send(&message)?;
        }
        self.next += 1;
        Ok(id)
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{deployment::Root, manifest::PackageManifest};
    use std::{fs, os::unix::fs::PermissionsExt};

    #[tokio::test]
    async fn only_initialize_uses_the_extended_write_deadline() {
        let tmp = tempfile::tempdir().unwrap();
        let worker = tmp.path().join("worker");
        fs::write(
            &worker,
            r#"#!/usr/bin/python3
import json,time
time.sleep(.3)
assert json.loads(input())['method']=='tenon.initialize'
print('{"jsonrpc":"2.0","id":1,"result":{}}',flush=True)
time.sleep(30)
"#,
        )
        .unwrap();
        fs::set_permissions(worker, fs::Permissions::from_mode(0o700)).unwrap();
        let pkg: PackageManifest = include_str!("../tests/fixtures/minimal/package.toml")
            .parse()
            .unwrap();
        let module = &pkg.modules()[0];
        let root = Root::open(tmp.path()).unwrap();
        root.initialize_data(module).unwrap();
        let mut launch = root.prepare(module, tmp.path()).unwrap();
        // 两帧均大于管道容量；入口准备期间不读首帧，随后不再读普通帧。
        launch.params["config"]["text"] = json!("x".repeat(900_000));
        let mut peer = Peer::spawn_timed(
            launch,
            Duration::from_millis(100),
            Some(Instant::now() + Duration::from_secs(10)),
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(4), async {
            assert_eq!(peer.incoming.recv().await.unwrap().unwrap()["id"], 1);
            peer.send(&json!({"jsonrpc":"2.0","id":2,"result":"x".repeat(900_000)}))
                .unwrap();
            assert_eq!(
                peer.incoming.recv().await.unwrap().unwrap_err().kind(),
                io::ErrorKind::TimedOut
            );
        })
        .await
        .unwrap();
        peer.child.kill().await.unwrap();
    }
}
