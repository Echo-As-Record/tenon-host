//! 每实例状态转换由宿主串行驱动，退出回收可单独调度。
use crate::{
    deployment::{Launch, invalid},
    rpc::{Incoming, Peer},
};
use serde_json::{Value, json};
use std::{collections::VecDeque, io, time::Duration};
use tokio::time::{Instant, sleep, timeout};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Stopped,
    Waiting,
    Starting,
    Ready,
    Stopping,
    Failed,
}

#[derive(Default)]
pub struct Retry {
    attempts: VecDeque<Instant>,
}
impl Retry {
    pub fn failure(&mut self, now: Instant) -> Option<Instant> {
        while self
            .attempts
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
        {
            self.attempts.pop_front();
        }
        if self.attempts.len() >= 5 {
            return None;
        }
        let delay = Duration::from_secs(1 << self.attempts.len());
        self.attempts.push_back(now);
        Some(now + delay)
    }
}

/// Ok 表示已回收；只有 Graceful 同时证明收到正确应答且主进程正常退出。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shutdown {
    Graceful,
    SendFailed,
    Unacknowledged,
    AbnormalExit,
    Forced,
}

pub struct Instance {
    pub peer: Peer,
    state: State,
    accepted: bool,
    deadline: Instant,
    group: i32,
}
pub fn success(id: u64, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
pub fn reject(id: u64, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message,"data":{"execution":"not_started"}}})
}

fn signal(group: i32, sig: i32) -> io::Result<()> {
    // SAFETY: group 是由本宿主创建的正进程组编号。
    if unsafe { libc::kill(-group, sig) } != 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(e);
        }
    }
    Ok(())
}

impl Instance {
    pub fn start(launch: Launch, budget: Duration) -> io::Result<Self> {
        Self::start_until(launch, Instant::now() + budget, false)
    }
    pub(crate) fn start_until(
        launch: Launch,
        deadline: Instant,
        extend_init_write: bool,
    ) -> io::Result<Self> {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        // SAFETY: 仅设置本进程的 Linux 子进程接管标志。
        if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let peer = Peer::spawn_with_init_deadline(launch, extend_init_write.then_some(deadline))?;
        let group = peer.child.id().ok_or(invalid("missing pid"))? as i32;
        Ok(Self {
            peer,
            group,
            deadline,
            accepted: false,
            state: State::Starting,
        })
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn stop(&mut self) {
        self.state = State::Stopping;
    }
    /// 一次最多消费一帧。其余方法交回服务目录和路由层。
    pub fn poll(&mut self, dependencies_ok: bool) -> io::Result<Option<Value>> {
        Ok(self.poll_timed(dependencies_ok)?.map(|v| v.value))
    }
    pub(crate) fn poll_timed(&mut self, dependencies_ok: bool) -> io::Result<Option<Incoming>> {
        if !dependencies_ok {
            self.stop();
        }
        if self.state == State::Starting && Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if self.peer.child.try_wait()?.is_some() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let v = match self.peer.incoming.try_recv() {
            Ok(v) => v?,
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => return Ok(None),
            Err(_) => return Err(io::ErrorKind::BrokenPipe.into()),
        };
        if v.get("method").is_none() && v["id"] == 1 {
            if self.accepted || !v["result"].is_object() {
                return Err(invalid("initialization rejected"));
            }
            self.accepted = true;
        } else if v["method"] == "tenon.ready" {
            let id = v["id"].as_u64().ok_or(invalid("ready requires request"))?;
            if self.state == State::Starting && self.accepted && dependencies_ok {
                self.peer.send(&success(id, json!({})))?;
                self.state = State::Ready;
            } else {
                self.peer.send(&reject(id, -32008, "invalid_state"))?;
            }
        } else {
            return Ok(Some(v));
        }
        Ok(None)
    }
    pub async fn shutdown(mut self, reason: &str, grace: Duration) -> io::Result<Shutdown> {
        self.stop();
        let end = Instant::now() + grace;
        let request = self.peer.request(
            "tenon.shutdown",
            json!({"reason":reason,"timeout_ms":grace.as_millis()}),
        );
        let mut acknowledged = false;
        if let Ok(id) = request {
            while let Ok(Some(Ok(msg))) =
                tokio::time::timeout_at(end, self.peer.incoming.recv()).await
            {
                if msg.get("method").is_none() && msg["id"] == id {
                    acknowledged = msg["result"].is_object();
                    break;
                }
                if let Some(req) = msg["id"].as_u64()
                    && msg.get("method").is_some()
                {
                    let _ = self.peer.send(&reject(req, -32008, "invalid_state"));
                }
                if Instant::now() >= end {
                    break;
                }
            }
        }
        let exit = tokio::time::timeout_at(end, self.peer.child.wait()).await;
        let outcome = match exit {
            Err(_) => {
                signal(self.group, libc::SIGTERM)?;
                let _ = timeout(Duration::from_millis(200), self.peer.child.wait()).await;
                Shutdown::Forced
            }
            Ok(Err(e)) => return Err(e),
            Ok(Ok(_)) if request.is_err() => Shutdown::SendFailed,
            Ok(Ok(status)) if !status.success() => Shutdown::AbnormalExit,
            Ok(Ok(_)) if !acknowledged => Shutdown::Unacknowledged,
            Ok(Ok(_)) => Shutdown::Graceful,
        };
        signal(self.group, libc::SIGKILL)?;
        self.peer.child.wait().await?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            // SAFETY: 只回收该组的已接管后代，不与主进程的 wait 竞争。
            let n = unsafe { libc::waitpid(-self.group, std::ptr::null_mut(), libc::WNOHANG) };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::ECHILD) {
                    self.group = 0;
                    return Ok(outcome);
                }
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if n == 0 {
                sleep(Duration::from_millis(5)).await;
            }
        }
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        if self.group > 0 {
            let _ = signal(self.group, libc::SIGKILL);
        }
    }
}
