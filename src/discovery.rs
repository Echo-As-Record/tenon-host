//! 单写者目录，静态可行集合与运行中的 Ready 集合分开计算。
use crate::{
    deployment::invalid,
    identity::{ModuleId, ServiceId},
    lifecycle::success,
    manifest::{ModuleManifest, ServiceRequirement},
    rpc,
    version::ServiceVersion,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Grants {
    pub provide: BTreeSet<ServiceId>,
    pub consume: BTreeSet<ServiceId>,
}
#[derive(Clone)]
pub struct Entry {
    pub module: ModuleManifest,
    pub enabled: bool,
    pub grants: Grants,
}
pub type Catalog = BTreeMap<ModuleId, Entry>;
pub type Ready = BTreeMap<ModuleId, String>;

impl Entry {
    pub(crate) fn eligible(
        &self,
        req: &ServiceRequirement,
        other: &Entry,
    ) -> Option<ServiceVersion> {
        if !self.grants.consume.contains(&req.service)
            || !other.enabled
            || !other.grants.provide.contains(&req.service)
        {
            return None;
        }
        other
            .module
            .provides
            .get(&req.service)?
            .matching(&req.version)
    }
    fn missing(&self, all: &Catalog, available: impl Fn(&ModuleId) -> bool) -> Vec<ServiceId> {
        self.module
            .requires
            .iter()
            .filter(|r| {
                !r.optional
                    && !all
                        .iter()
                        .any(|(id, p)| available(id) && self.eligible(r, p).is_some())
            })
            .map(|r| r.service.clone())
            .collect()
    }
    pub fn satisfied(&self, all: &Catalog, ready: &Ready) -> bool {
        self.missing(all, |id| ready.contains_key(id)).is_empty()
    }
}

/// 输出每个受阻模块缺失的必要服务及仍在等待的候选模块。
pub fn blocked(all: &Catalog) -> BTreeMap<ModuleId, BTreeMap<ServiceId, Vec<ModuleId>>> {
    let mut feasible = BTreeSet::new();
    loop {
        let before = feasible.len();
        for (id, e) in all {
            if e.enabled && e.missing(all, |k| feasible.contains(k)).is_empty() {
                feasible.insert(id.clone());
            }
        }
        if feasible.len() == before {
            break;
        }
    }
    all.iter()
        .filter(|(id, e)| e.enabled && !feasible.contains(*id))
        .map(|(id, e)| {
            let mut needs = BTreeMap::new();
            for s in e.missing(all, |k| feasible.contains(k)) {
                let req = e.module.requires.iter().find(|r| r.service == s).unwrap();
                let candidates = all
                    .iter()
                    .filter(|(_, p)| e.eligible(req, p).is_some())
                    .map(|(k, _)| k.clone())
                    .collect();
                needs.insert(s, candidates);
            }
            (id.clone(), needs)
        })
        .collect()
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Binding {
    pub id: String,
    pub provider: ModuleId,
    pub instance: String,
    pub service: ServiceId,
    pub version: ServiceVersion,
}
struct Snapshot {
    authorized: bool,
    revision: u64,
    bindings: Vec<Binding>,
}
impl Snapshot {
    fn value(&self) -> Value {
        let bindings:Vec<_>=self.bindings.iter().map(|b|json!({"id":b.id,"provider":b.provider.as_str(),"version":b.version.to_string()})).collect();
        json!({"revision":self.revision,"bindings":bindings})
    }
}

/// 每个消费者实例独占一个视图，丢失同步后整个视图作废。
pub struct View {
    owner: String,
    next: u64,
    snapshots: BTreeMap<ServiceId, Snapshot>,
    valid: bool,
}
impl View {
    pub fn new(owner: &str) -> Self {
        Self {
            owner: owner.to_owned(),
            next: 0,
            snapshots: BTreeMap::new(),
            valid: true,
        }
    }
    pub fn binding(&self, owner: &str, id: &str) -> Option<&Binding> {
        if !self.valid || owner != self.owner {
            return None;
        }
        self.snapshots
            .values()
            .flat_map(|s| &s.bindings)
            .find(|b| b.id == id)
    }
    pub(crate) fn required_providers(&self, entry: &Entry) -> BTreeSet<ModuleId> {
        entry
            .module
            .requires
            .iter()
            .filter(|r| !r.optional)
            .filter_map(|r| self.snapshots.get(&r.service))
            .flat_map(|s| s.bindings.iter().map(|b| b.provider.clone()))
            .collect()
    }
    pub fn query(&self, service: &str) -> Option<Value> {
        if !self.valid {
            return None;
        }
        self.snapshots
            .get(&service.parse::<ServiceId>().ok()?)
            .filter(|snapshot| snapshot.authorized)
            .map(Snapshot::value)
    }
    pub fn refresh(
        &mut self,
        entry: &Entry,
        all: &Catalog,
        ready: &Ready,
    ) -> io::Result<Vec<Value>> {
        if !self.valid {
            return Err(invalid("invalidated subscription"));
        }
        self.valid = false;
        let mut changes = vec![];
        for req in &entry.module.requires {
            let service = &req.service;
            let previous = self.snapshots.get(service);
            let authorized = entry.grants.consume.contains(service);
            let mut bindings = vec![];
            for (provider, instance) in ready {
                let Some(version) = all.get(provider).and_then(|p| entry.eligible(req, p)) else {
                    continue;
                };
                let old = previous.and_then(|s| {
                    let index = s
                        .bindings
                        .binary_search_by(|b| b.provider.cmp(provider))
                        .ok()?;
                    s.bindings
                        .get(index)
                        .filter(|b| b.instance == *instance && b.version == version)
                });
                let id = match old {
                    Some(b) => b.id.clone(),
                    None => {
                        self.next = self
                            .next
                            .checked_add(1)
                            .ok_or(invalid("binding exhaustion"))?;
                        format!("b{}-{}", self.owner, self.next)
                    }
                };
                bindings.push(Binding {
                    id,
                    provider: provider.clone(),
                    instance: instance.clone(),
                    service: service.clone(),
                    version,
                });
            }
            if bindings.is_empty() && !req.optional {
                return Err(invalid("required service unavailable"));
            }
            if previous.is_some_and(|s| s.bindings == bindings && s.authorized == authorized) {
                continue;
            }
            let snapshot = Snapshot {
                authorized,
                revision: previous.map_or(1, |s| s.revision + 1),
                bindings,
            };
            let mut value = snapshot.value();
            rpc::encode(&success(9007199254740991, value.clone()))?;
            value["service"] = json!(service.as_str());
            if previous.is_some() {
                let notification =
                    json!({"jsonrpc":"2.0","method":"tenon.services_changed","params":value});
                rpc::encode(&notification)?;
                changes.push(notification);
            }
            self.snapshots.insert(service.clone(), snapshot);
        }
        self.valid = true;
        Ok(changes)
    }
    pub fn initial(&self, entry: &Entry) -> io::Result<Value> {
        let mut deps = vec![];
        for r in &entry.module.requires {
            // initialize 保留已声明的可选项，未授权时仅交付空绑定；主动查询另行鉴权。
            if !self.valid {
                return Err(invalid("invalidated subscription"));
            }
            let mut v = self
                .snapshots
                .get(&r.service)
                .ok_or(invalid("missing subscription"))?
                .value();
            v["service"] = json!(r.service.as_str());
            v["version"] = json!(r.version.to_string());
            deps.push(v);
        }
        Ok(Value::Array(deps))
    }
}
