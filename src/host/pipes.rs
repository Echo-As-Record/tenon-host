//! 只托管未领取端点。成功 sendmsg 是交付边界，此后宿主不再占有该端点。
use super::*;
use crate::{discovery::Binding, pipe::data_pipe};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    os::fd::{AsFd, OwnedFd},
};

const TTL: Duration = Duration::from_secs(10);
const PER_INSTANCE: usize = 16;
const TOTAL: usize = 128;
const PER_SECOND: usize = 64;
const BAD: Error = (-32602, "invalid_params");
const STALE: Error = (-32002, "invalid_pipe");
const UNAVAILABLE: Error = (-32008, "pipe_unavailable");
const BUSY: Error = (-32006, "overloaded");
type Error = (i32, &'static str);

#[derive(Default)]
pub(super) struct Rate(VecDeque<Instant>);
impl Rate {
    fn charge(&mut self, now: Instant) -> Result<(), Error> {
        while self
            .0
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(1))
        {
            self.0.pop_front();
        }
        if self.0.len() >= PER_SECOND {
            return Err(BUSY);
        }
        self.0.push_back(now);
        Ok(())
    }
}

pub(super) type Pending = BTreeMap<String, Offer>;
pub(super) struct Offer {
    creator: ModuleId,
    instance: String,
    binding: Binding,
    direction: &'static str,
    end: OwnedFd,
    expires: Instant,
}
impl Offer {
    fn active(&self, slots: &BTreeMap<ModuleId, Slot>, now: Instant) -> bool {
        if now >= self.expires {
            return false;
        }
        let Some(source) = slots.get(&self.creator).and_then(|slot| slot.live.as_ref()) else {
            return false;
        };
        source.drain.is_none()
            && source.process.peer.instance() == self.instance
            && source.view.binding(&self.instance, &self.binding.id) == Some(&self.binding)
            && slots
                .get(&self.binding.provider)
                .and_then(|slot| slot.live.as_ref())
                .is_some_and(|target| {
                    target.drain.is_none()
                        && target.process.peer.instance() == self.binding.instance
                })
    }
}

fn pipe_id() -> Result<String, Error> {
    let mut bytes = [0u8; 16];
    // SAFETY: 写入 16 字节栈缓冲区；不阻塞事件循环，失败时不分配引用。
    let n = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), libc::GRND_NONBLOCK) };
    if n != bytes.len() as isize {
        return Err(BUSY);
    }
    Ok(format!("p{:032x}", u128::from_ne_bytes(bytes)))
}

impl Host {
    // 服务视图变化时清掉失去原绑定的端点。普通 tick 只需看有界表的时限。
    pub(super) fn reconcile_pipes(&mut self) {
        let now = Instant::now();
        self.pipes.retain(|_, p| p.active(&self.slots, now));
    }

    pub(super) fn expire_pipes(&mut self) {
        let now = Instant::now();
        self.pipes.retain(|_, p| now < p.expires);
    }

    pub(super) fn pipe_request(
        &mut self,
        id: &ModuleId,
        req: u64,
        method: &str,
        params: &Value,
    ) -> io::Result<()> {
        match self.dispatch_pipe(id, req, method, params) {
            Ok(()) => Ok(()),
            Err((code, message)) => self.slots[id]
                .live
                .as_ref()
                .unwrap()
                .process
                .peer
                .send(&reject(req, code, message)),
        }
    }

    fn dispatch_pipe(
        &mut self,
        id: &ModuleId,
        req: u64,
        method: &str,
        params: &Value,
    ) -> Result<(), Error> {
        let live = self.slots[id].live.as_ref().unwrap();
        let peer = &live.process.peer;
        if live.process.state() != State::Ready || !peer.supports_pipe() {
            return Err(UNAVAILABLE);
        }
        let fields = params.as_object().ok_or(BAD)?.len();
        if method == "tenon.pipe.create" {
            if fields != 2 {
                return Err(BAD);
            }
            let direction = match params["direction"].as_str() {
                Some("send") => "send",
                Some("receive") => "receive",
                _ => return Err(BAD),
            };
            let binding = self
                .resolve_binding(id, params["binding"].as_str().ok_or(BAD)?)?
                .clone();
            return self.create_pipe(id, req, binding, direction);
        }
        if fields != 1 {
            return Err(BAD);
        }
        let key = params["pipe_id"]
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or(BAD)?;
        let offer = self.pipes.get(key).ok_or(STALE)?;
        if !offer.active(&self.slots, Instant::now()) {
            self.pipes.remove(key);
            return Err(STALE);
        }
        if method == "tenon.pipe.cancel" {
            if &offer.creator != id || offer.instance != peer.instance() {
                return Err(STALE);
            }
            let confirm = peer
                .reserve_reply(&success(req, json!({})))
                .map_err(|_| BUSY)?;
            self.pipes.remove(key);
            confirm();
        } else {
            if &offer.binding.provider != id || offer.binding.instance != peer.instance() {
                return Err(STALE);
            }
            let b = self.resolve_binding(&offer.creator, &offer.binding.id)?;
            let reply = success(
                req,
                json!({"pipe_id":key,"direction":offer.direction,
                "caller":{"module":offer.creator.as_str(),"instance":offer.instance},
                "service":b.service.as_str(),"version":b.version.to_string()}),
            );
            peer.send_pipe(req, &reply, offer.end.as_fd())
                .map_err(|_| BUSY)?;
            self.pipes.remove(key);
        }
        Ok(())
    }

    fn create_pipe(
        &mut self,
        id: &ModuleId,
        req: u64,
        binding: Binding,
        direction: &'static str,
    ) -> Result<(), Error> {
        let target = self.slots[&binding.provider]
            .live
            .as_ref()
            .ok_or(UNAVAILABLE)?;
        if !target.process.peer.supports_pipe() {
            return Err(UNAVAILABLE);
        }
        if self.pipes.len() >= TOTAL
            || [id, &binding.provider].iter().any(|&k| {
                self.pipes
                    .values()
                    .filter(|p| &p.creator == k || &p.binding.provider == k)
                    .count()
                    >= PER_INSTANCE
            })
        {
            return Err(BUSY);
        }
        let now = Instant::now();
        let source = self.slots.get_mut(id).unwrap().live.as_mut().unwrap();
        source.pipe_rate.charge(now)?;
        let key = pipe_id()?;
        if self.pipes.contains_key(&key) {
            return Err(BUSY);
        }
        let [read, write] = data_pipe().map_err(|_| BUSY)?;
        let (local, end) = if direction == "send" {
            (write, read)
        } else {
            (read, write)
        };
        let peer = &source.process.peer;
        let reply = success(req, json!({"pipe_id":key}));
        peer.send_pipe(req, &reply, local.as_fd())
            .map_err(|_| BUSY)?;
        self.pipes.insert(
            key,
            Offer {
                creator: id.clone(),
                instance: peer.instance().to_owned(),
                binding,
                direction,
                end,
                expires: now + TTL,
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creation_budget_is_rolling_and_recovers() {
        let mut rate = Rate::default();
        let start = Instant::now();
        for _ in 0..PER_SECOND {
            rate.charge(start).unwrap();
        }
        assert_eq!(rate.charge(start + Duration::from_millis(999)), Err(BUSY));
        rate.charge(start + Duration::from_secs(1)).unwrap();
    }
}
