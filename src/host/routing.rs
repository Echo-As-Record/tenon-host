//! 所有映射仅在 Host 的串行事件内修改，键为下游实例和下游请求号。
use super::*;
use serde_json::{Value, json};

pub(super) type Calls = BTreeMap<(String, u64), Call>;
pub(super) struct Call {
    pub source: ModuleId,
    source_instance: String,
    req: u64,
    pub target: ModuleId,
    deadline: Instant,
    depth: u8,
}
fn unknown(id: u64, code: i32, message: &str) -> Value {
    let mut v = reject(id, code, message);
    v["error"]["data"]["execution"] = json!("unknown");
    v
}

impl Host {
    fn deliver(&mut self, c: &Call, msg: &Value) {
        if self.instance(&c.source) != Some(&c.source_instance) {
            return;
        }
        let peer = &self.slots[&c.source].live.as_ref().unwrap().process.peer;
        if peer.send(msg).is_err() && peer.send(&unknown(c.req, -32006, "overloaded")).is_err() {
            self.fail(&c.source, io::ErrorKind::WouldBlock.into());
            self.reconcile();
        }
    }
    fn cancel(&mut self, key: (String, u64), code: i32, reason: &str) {
        let Some(c) = self.calls.remove(&key) else {
            return;
        };
        if self.instance(&c.target) == Some(&key.0) {
            let peer = &self.slots[&c.target].live.as_ref().unwrap().process.peer;
            let _ =
                peer.send(&json!({"jsonrpc":"2.0","method":"tenon.cancel","params":{"id":key.1}}));
        }
        self.deliver(&c, &unknown(c.req, code, reason));
    }
    pub(super) fn expire(&mut self) {
        let now = Instant::now();
        let stale: Vec<_> = self
            .calls
            .iter()
            .filter_map(|(k, c)| {
                if c.deadline <= now {
                    Some((k.clone(), -32004, "deadline_exceeded"))
                } else if self.instance(&c.target) != Some(&k.0)
                    || self.instance(&c.source) != Some(&c.source_instance)
                {
                    Some((k.clone(), -32007, "module_exited"))
                } else {
                    None
                }
            })
            .collect();
        for (k, n, m) in stale {
            self.cancel(k, n, m)
        }
    }

    // 普通调用与管道建立/领取使用同一份实时绑定和服务许可。
    pub(super) fn resolve_binding(
        &self,
        id: &ModuleId,
        binding: &str,
    ) -> Result<&crate::discovery::Binding, (i32, &'static str)> {
        let live = self.slots[id]
            .live
            .as_ref()
            .ok_or((-32008, "invalid_state"))?;
        let b = live
            .view
            .binding(live.process.peer.instance(), binding)
            .ok_or((-32002, "invalid_binding"))?;
        if self.ready.get(&b.provider) != Some(&b.instance) {
            return Err((-32001, "service_unavailable"));
        }
        if !self.catalog[id].grants.consume.contains(&b.service)
            || !self.catalog[&b.provider]
                .grants
                .provide
                .contains(&b.service)
        {
            return Err((-32003, "permission_denied"));
        }
        Ok(b)
    }

    fn admit(
        &mut self,
        id: &ModuleId,
        req: u64,
        p: &Value,
        received_at: Instant,
    ) -> Result<(), (i32, &'static str)> {
        let live = self.slots[id].live.as_ref().unwrap();
        if live.drain.is_some() {
            return Err((-32008, "invalid_state"));
        }
        let source_instance = live.process.peer.instance().to_string();
        let bad = (-32602, "invalid_params");
        let method = p["method"].as_str().filter(|s| !s.is_empty()).ok_or(bad)?;
        if !p["arguments"].is_object() || p.get("caller").is_some() {
            return Err(bad);
        }
        let b = self
            .resolve_binding(id, p["binding"].as_str().ok_or(bad)?)?
            .clone();
        let ms = match p.get("timeout_ms") {
            None => 30000,
            Some(v) => v.as_u64().ok_or(bad)?.min(30000),
        };
        let mut deadline = received_at + Duration::from_millis(ms);
        let mut depth = 1;
        if let Some(parent) = p.get("parent_id") {
            let c = self
                .calls
                .get(&(source_instance.clone(), parent.as_u64().ok_or(bad)?))
                .ok_or((-32008, "invalid_parent"))?;
            deadline = deadline.min(c.deadline);
            depth = c.depth + 1;
            if depth > 8 {
                return Err((-32010, "call_depth_exceeded"));
            }
        }
        let overloaded = (-32006, "overloaded");
        if self.calls.len() >= 1024
            || [id, &b.provider].iter().any(|k| {
                self.calls
                    .values()
                    .filter(|c| &c.source == *k || &c.target == *k)
                    .count()
                    >= 128
            })
        {
            return Err(overloaded);
        }
        let budget = deadline
            .saturating_duration_since(Instant::now())
            .as_millis();
        if budget == 0 {
            return Err((-32004, "deadline_exceeded"));
        }
        let target = self
            .slots
            .get_mut(&b.provider)
            .unwrap()
            .live
            .as_mut()
            .unwrap();
        let invoke = json!({"service":b.service.as_str(),"version":b.version.to_string(),"method":method,"arguments":p["arguments"],"timeout_ms":budget,"caller":{"module":id.as_str(),"instance":source_instance}});
        let downstream = target
            .process
            .peer
            .request_before("tenon.invoke", invoke, Some(deadline))
            .map_err(|_| overloaded)?;
        self.calls.insert(
            (b.instance, downstream),
            Call {
                source: id.clone(),
                source_instance,
                req,
                target: b.provider,
                deadline,
                depth,
            },
        );
        Ok(())
    }

    pub(super) fn route(
        &mut self,
        id: &ModuleId,
        v: &Value,
        received_at: Instant,
    ) -> io::Result<bool> {
        let owner = self.instance(id).unwrap().to_string();
        let req = v["id"].as_u64();
        match v["method"].as_str() {
            Some("tenon.call") => {
                if let Some(req) = req
                    && let Err((code, msg)) = self.admit(id, req, &v["params"], received_at)
                {
                    self.slots[id]
                        .live
                        .as_ref()
                        .unwrap()
                        .process
                        .peer
                        .send(&reject(req, code, msg))?;
                }
            }
            Some("tenon.cancel") if req.is_none() => {
                if let Some(key) = self
                    .calls
                    .iter()
                    .find(|(_, c)| {
                        c.source_instance == owner && Some(c.req) == v["params"]["id"].as_u64()
                    })
                    .map(|(k, _)| k.clone())
                {
                    self.cancel(key, -32005, "cancelled");
                }
            }
            None => {
                let Some(c) = self.calls.remove(&(owner, req.unwrap())) else {
                    return Ok(true);
                };
                let msg = if Instant::now() >= c.deadline {
                    unknown(c.req, -32004, "deadline_exceeded")
                } else if let Some(result) = v.get("result") {
                    success(c.req, result.clone())
                } else if v["error"]["code"] == -32020 && v["error"]["data"]["type"].is_string() {
                    json!({"jsonrpc":"2.0","id":c.req,"error":v["error"]})
                } else {
                    unknown(c.req, -32603, "invalid_provider_response")
                };
                self.deliver(&c, &msg);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
