//! 宿主事件循环。每次处理一个连接事件后先传播目录变化，再读取下一条消息。
use crate::{
    deployment::{Root, invalid},
    discovery::{Catalog, Grants, Ready, View},
    identity::ModuleId,
    integrity::{Approval, LaunchChecks},
    lifecycle::{Instance, Retry, Shutdown, State, reject, success},
};
mod changes;
mod pipes;
mod routing;
use crate::rpc::Incoming;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle, time::Instant};

struct Live {
    pipe_rate: pipes::Rate,
    process: Instance,
    view: View,
    wait_for: BTreeSet<ModuleId>,
    drain: Option<(Instant, &'static str)>,
}
#[derive(Default)]
struct Slot {
    live: Option<Live>,
    approval: Option<Approval>,
    checking: Option<oneshot::Receiver<bool>>,
    retiring: Option<JoinHandle<io::Result<Shutdown>>>,
    last_shutdown: Option<Shutdown>,
    // 不能用重试或重新启用来解除未确认回收的状态。
    reap_error: Option<String>,
    paused: bool,
    retry: Retry,
    after: Option<Instant>,
    fault: Option<String>,
}

impl Slot {
    fn reset_retry(&mut self) {
        self.fault = None;
        self.after = None;
        self.retry = Retry::default();
    }

    async fn finish_retiring(&mut self) {
        if let Some(task) = &mut self.retiring {
            let result = task.await.map_err(io::Error::other).flatten();
            self.retiring = None;
            match result {
                Ok(outcome) => self.last_shutdown = Some(outcome),
                Err(e) => {
                    self.last_shutdown = None;
                    self.reap_error = Some(format!("reap failed: {e}"));
                }
            }
        }
    }
}

pub struct Host {
    root: Root,
    catalog: Catalog,
    paths: BTreeMap<ModuleId, PathBuf>,
    slots: BTreeMap<ModuleId, Slot>,
    ready: Ready,
    calls: routing::Calls,
    pipes: pipes::Pending,
    pub(crate) inherit_proxy: bool,
    pub grace: Duration,
    pub startup: Duration,
}
impl Host {
    fn check_deployment(catalog: &Catalog, paths: &BTreeMap<ModuleId, PathBuf>) -> io::Result<()> {
        if catalog.iter().any(|(id, e)| {
            id != &e.module.id
                || !paths.contains_key(id)
                || e.module.protocol.to_string() != "1.0"
                || e.module.check_startup_timeout().is_err()
        }) {
            return Err(invalid("invalid deployment"));
        }
        Ok(())
    }
    pub fn new(
        root: Root,
        catalog: Catalog,
        paths: BTreeMap<ModuleId, PathBuf>,
    ) -> io::Result<Self> {
        Self::check_deployment(&catalog, &paths)?;
        let slots = catalog
            .keys()
            .map(|id| (id.clone(), Slot::default()))
            .collect();
        Ok(Self {
            root,
            catalog,
            paths,
            slots,
            ready: Ready::new(),
            calls: Default::default(),
            pipes: Default::default(),
            inherit_proxy: false,
            grace: Duration::from_secs(10),
            startup: Duration::from_secs(30),
        })
    }
    pub(crate) fn bind_approval(&mut self, id: ModuleId, approval: Approval) {
        if let Some(slot) = self.slots.get_mut(&id) {
            slot.approval = Some(approval);
        }
    }
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }
    pub fn state(&self, id: &ModuleId) -> State {
        let s = &self.slots[id];
        if s.retiring.is_some() {
            State::Stopping
        } else if let Some(l) = &s.live {
            l.process.state()
        } else if s.reap_error.is_some() {
            State::Failed
        } else if !self.catalog[id].enabled {
            State::Stopped
        } else if s.fault.is_some() {
            State::Failed
        } else {
            State::Waiting
        }
    }
    pub(crate) fn paused(&self, id: &ModuleId) -> bool {
        self.slots[id].paused
    }
    pub fn last_shutdown(&self, id: &ModuleId) -> Option<Shutdown> {
        self.slots[id].last_shutdown
    }
    pub fn fault(&self, id: &ModuleId) -> Option<&str> {
        let s = &self.slots[id];
        s.reap_error.as_deref().or(s.fault.as_deref())
    }
    pub fn instance(&self, id: &ModuleId) -> Option<&str> {
        Some(self.slots.get(id)?.live.as_ref()?.process.peer.instance())
    }
    pub fn authorize(&mut self, id: &ModuleId, grants: Grants) -> io::Result<()> {
        self.catalog
            .get_mut(id)
            .ok_or(invalid("unknown module"))?
            .grants = grants;
        self.reconcile();
        Ok(())
    }
    pub(crate) fn check_enabled(&self, id: &ModuleId, on: bool, cascade: bool) -> io::Result<()> {
        if !self.catalog.contains_key(id) {
            return Err(invalid("unknown module"));
        }
        if on {
            if self.slots[id].reap_error.is_some() {
                return Err(invalid("previous instance not reaped"));
            }
            self.root.check_data(&self.catalog[id].module)?;
        } else if !cascade && !self.impact(&BTreeSet::from([id.clone()])).is_empty() {
            return Err(invalid("required by running module"));
        }
        Ok(())
    }
    pub fn set_enabled(&mut self, id: &ModuleId, on: bool, cascade: bool) -> io::Result<()> {
        self.check_enabled(id, on, cascade)?;
        self.catalog.get_mut(id).unwrap().enabled = on;
        let s = self.slots.get_mut(id).unwrap();
        s.reset_retry();
        if !on {
            s.checking = None;
            self.drain(id, "disabled");
            self.reconcile();
        }
        Ok(())
    }
    fn retire(&mut self, id: &ModuleId, reason: &'static str) {
        self.ready.remove(id);
        let s = self.slots.get_mut(id).unwrap();
        if let Some(mut live) = s.live.take() {
            live.process.stop();
            let grace = self.grace;
            s.retiring = Some(tokio::spawn(async move {
                live.process.shutdown(reason, grace).await
            }));
        }
    }
    fn drain(&mut self, id: &ModuleId, reason: &'static str) {
        self.ready.remove(id);
        if let Some(live) = self.slots.get_mut(id).unwrap().live.as_mut() {
            live.process.stop();
            live.drain
                .get_or_insert((Instant::now() + self.grace, reason));
        }
    }
    // 先确定整个停止集合，再按失效前的必要绑定连边。环由共同的排空期限兜底。
    fn order_drains(&mut self) {
        let edges: Vec<_> = self
            .slots
            .iter()
            .filter_map(|(id, slot)| {
                let live = slot.live.as_ref()?;
                live.drain?;
                Some((id.clone(), live.view.required_providers(&self.catalog[id])))
            })
            .collect();
        for (consumer, providers) in edges {
            for provider in providers {
                if provider != consumer
                    && let Some(upstream) =
                        self.slots.get_mut(&provider).and_then(|s| s.live.as_mut())
                    && upstream.drain.is_some()
                {
                    upstream.wait_for.insert(consumer.clone());
                }
            }
        }
    }
    fn waiting_for_consumers(&self, id: &ModuleId) -> bool {
        self.slots[id]
            .live
            .as_ref()
            .is_some_and(|l| l.wait_for.iter().any(|k| self.state(k) == State::Stopping))
    }
    fn fail(&mut self, id: &ModuleId, e: io::Error) {
        self.retire(id, "failed");
        let s = self.slots.get_mut(id).unwrap();
        s.fault = Some(e.to_string());
        s.after = if e.kind() == io::ErrorKind::InvalidData {
            None
        } else {
            s.retry.failure(Instant::now())
        };
    }
    fn reconcile(&mut self) {
        loop {
            let mut lost = vec![];
            let mut failed = vec![];
            for (id, slot) in &mut self.slots {
                let Some(live) = &mut slot.live else { continue };
                let e = &self.catalog[id];
                if !e.enabled || live.drain.is_some() {
                    continue;
                }
                if !e.satisfied(&self.catalog, &self.ready) {
                    lost.push(id.clone());
                    continue;
                }
                let sent = live
                    .view
                    .refresh(e, &self.catalog, &self.ready)
                    .and_then(|changes| {
                        for v in changes {
                            live.process.peer.send(&v)?;
                        }
                        Ok(())
                    });
                if let Err(e) = sent {
                    failed.push((id.clone(), e));
                }
            }
            if lost.is_empty() && failed.is_empty() {
                break;
            }
            for id in lost {
                self.drain(&id, "dependency_lost")
            }
            self.order_drains();
            for (id, e) in failed {
                self.fail(&id, e)
            }
        }
        self.reconcile_pipes();
    }
    pub(crate) fn startup_budget(&self, id: &ModuleId) -> Duration {
        self.catalog[id]
            .module
            .startup_timeout_ms
            .map_or(self.startup, Duration::from_millis)
    }
    fn start(&self, id: &ModuleId) -> io::Result<Live> {
        let e = &self.catalog[id];
        let deadline = Instant::now() + self.startup_budget(id);
        let mut l = self.root.prepare(&e.module, &self.paths[id])?;
        if self.inherit_proxy {
            l.inherit_proxy();
        }
        let mut view = View::new(l.params["instance"].as_str().unwrap());
        view.refresh(e, &self.catalog, &self.ready)?;
        l.params["dependencies"] = view.initial(e)?;
        Ok(Live {
            pipe_rate: Default::default(),
            process: Instance::start_until(l, deadline, e.module.startup_timeout_ms.is_some())?,
            view,
            drain: None,
            wait_for: Default::default(),
        })
    }
    fn message(&mut self, id: &ModuleId, v: Incoming) -> io::Result<()> {
        if self.route(id, &v, v.received_at)? {
            return Ok(());
        }
        let Some(req) = v["id"].as_u64() else {
            return Ok(());
        };
        if let Some(method @ ("tenon.pipe.create" | "tenon.pipe.accept" | "tenon.pipe.cancel")) =
            v["method"].as_str()
        {
            return self.pipe_request(id, req, method, &v["params"]);
        }
        let live = self.slots[id].live.as_ref().unwrap();
        let reply = match v["method"].as_str() {
            Some("tenon.services") if live.drain.is_some() => reject(req, -32008, "invalid_state"),
            Some("tenon.services") => v["params"]["service"]
                .as_str()
                .and_then(|s| live.view.query(s))
                .map(|v| success(req, v))
                .unwrap_or_else(|| reject(req, -32003, "permission_denied")),
            Some(_) => reject(req, -32601, "method_not_found"),
            None => return Ok(()),
        };
        live.process.peer.send(&reply)
    }
    pub async fn tick(&mut self) {
        self.expire();
        self.expire_pipes();
        let mut checks = LaunchChecks::default();
        let keys: Vec<_> = self.slots.keys().cloned().collect();
        for id in &keys {
            let waiting = self.waiting_for_consumers(id);
            let slot = self.slots.get_mut(id).unwrap();
            if let Some(task) = &mut slot.retiring {
                if !task.is_finished() {
                    continue;
                }
                slot.finish_retiring().await;
            }
            if slot.live.is_none() {
                if slot.paused || slot.reap_error.is_some() || !self.catalog[id].enabled {
                    continue;
                }
                if slot.fault.is_some() && slot.after.is_none_or(|t| t > Instant::now()) {
                    continue;
                }
                if !self.catalog[id].satisfied(&self.catalog, &self.ready) {
                    slot.checking = None;
                    continue;
                }
                // 仅在即将启动时检查，不让文件 I/O 阻塞其他模块的 RPC 和截止时间。
                if let Some(approval) = &slot.approval {
                    let Some(check) = &mut slot.checking else {
                        slot.checking = Some(checks.request(&self.paths[id], approval));
                        continue;
                    };
                    match check.try_recv() {
                        Err(oneshot::error::TryRecvError::Empty) => continue,
                        Ok(true) => slot.checking = None,
                        _ => {
                            slot.checking = None;
                            self.fail(id, invalid("package integrity verification failed"));
                            continue;
                        }
                    }
                }
                match self.start(id) {
                    Ok(live) => {
                        let s = self.slots.get_mut(id).unwrap();
                        s.fault = None;
                        s.live = Some(live);
                    }
                    Err(e) => self.fail(id, e),
                }
                continue;
            }
            let live = slot.live.as_mut().unwrap();
            if let Some((end, why)) = live.drain
                && (end <= Instant::now()
                    || (!waiting
                        && !self
                            .calls
                            .values()
                            .any(|c| &c.source == id || &c.target == id)))
            {
                self.retire(id, why);
                continue;
            }
            let before = live.process.state();
            let result = live.process.poll_timed(true);
            let activated = before != live.process.state();
            if activated {
                self.ready
                    .insert(id.clone(), live.process.peer.instance().to_string());
                self.reconcile();
            }
            if let Err(e) = result.and_then(|v| match v {
                Some(v) => self.message(id, v),
                None => Ok(()),
            }) {
                if self.state(id) == State::Stopping {
                    self.retire(id, "stopping")
                } else {
                    self.fail(id, e);
                }
                self.reconcile();
            }
        }
        checks.dispatch();
        tokio::task::yield_now().await;
    }
    pub async fn shutdown(&mut self) {
        self.pipes.clear();
        let ids: Vec<_> = self.slots.keys().cloned().collect();
        for id in &ids {
            self.drain(id, "host_shutdown");
        }
        self.order_drains();
        while self.slots.values().any(|s| s.live.is_some()) {
            self.expire();
            for s in self.slots.values_mut() {
                if s.retiring.as_ref().is_some_and(JoinHandle::is_finished) {
                    s.finish_retiring().await;
                }
            }
            for id in &ids {
                let waiting = self.waiting_for_consumers(id);
                if let Some(live) = self.slots.get_mut(id).unwrap().live.as_mut() {
                    if live.drain.unwrap().0 <= Instant::now()
                        || (!waiting
                            && !self
                                .calls
                                .values()
                                .any(|c| &c.source == id || &c.target == id))
                    {
                        self.retire(id, "host_shutdown");
                        continue;
                    }
                    if let Ok(Some(v)) = live.process.poll_timed(false) {
                        let _ = self.message(id, v);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        for s in self.slots.values_mut() {
            s.finish_retiring().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::Entry;
    use crate::manifest::{PackageManifest, ServiceRequirement};
    use std::{os::unix::fs::PermissionsExt, path::Path};

    mod changes;

    fn worker(p: &Path) -> Entry {
        let worker = p.join("worker");
        std::fs::write(
            &worker,
            r#"#!/usr/bin/python3
import sys,json
input()
print('{"jsonrpc":"2.0","id":1,"result":{}}',flush=True)
print('{"jsonrpc":"2.0","method":"tenon.ready","params":{},"id":1}',flush=True)
for line in sys.stdin:
 v=json.loads(line)
 if v.get('method')=='tenon.shutdown':
  print(json.dumps(dict(jsonrpc='2.0',id=v['id'],result={})),flush=True)
  break
"#,
        )
        .unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
        let pkg: PackageManifest = include_str!("../tests/fixtures/minimal/package.toml")
            .parse()
            .unwrap();
        Entry {
            module: pkg.modules()[0].clone(),
            enabled: true,
            grants: Grants::default(),
        }
    }

    async fn until(h: &mut Host, condition: impl Fn(&Host) -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !condition(h) {
                h.tick().await;
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn ready(h: &mut Host) {
        until(h, |h| h.slots.keys().all(|id| h.state(id) == State::Ready)).await;
    }

    #[tokio::test]
    async fn oversized_subscription_retires_only_the_affected_peer() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path();
        let root = Root::open(p).unwrap();
        let mut consumer = worker(p);
        let mut other = consumer.clone();
        other.module.id = "demo.minimal.other".parse().unwrap();
        let service: crate::identity::ServiceId = "demo.x".parse().unwrap();
        consumer.module.requires.push(ServiceRequirement {
            service: service.clone(),
            optional: true,
            version: "1.0".parse().unwrap(),
        });
        consumer.grants.consume.insert(service.clone());
        let c = consumer.module.id.clone();
        let o = other.module.id.clone();
        root.initialize_data(&consumer.module).unwrap();
        root.initialize_data(&other.module).unwrap();
        let mut h = Host::new(
            root,
            Catalog::from([(c.clone(), consumer), (o.clone(), other.clone())]),
            BTreeMap::from([(c.clone(), p.to_owned()), (o.clone(), p.to_owned())]),
        )
        .unwrap();
        ready(&mut h).await;
        let original = h.instance(&c).unwrap().to_owned();
        let healthy = h.instance(&o).unwrap().to_owned();
        // 只合成目录中的提供者；两个消费者均使用真实子进程，不启动一万个进程。
        other.module.provides.insert(
            service.clone(),
            crate::version::OfferedVersions::new(["1.0".parse().unwrap()]).unwrap(),
        );
        other.grants.provide.insert(service);
        for i in 0..12000 {
            let id: ModuleId = format!("demo.minimal.provider{i}").parse().unwrap();
            other.module.id = id.clone();
            h.catalog.insert(id.clone(), other.clone());
            h.ready.insert(id, format!("r{i}"));
        }
        h.reconcile();
        assert!(h.instance(&c).is_none());
        assert!(h.fault(&c).unwrap().contains("1 MiB"));
        h.catalog.retain(|id, _| id == &c || id == &o);
        h.ready.retain(|id, _| id == &o);
        h.set_enabled(&c, true, false).unwrap();
        ready(&mut h).await;
        assert_ne!(h.instance(&c), Some(original.as_str()));
        assert_eq!(h.instance(&o), Some(healthy.as_str()));
        h.shutdown().await;
    }
}
