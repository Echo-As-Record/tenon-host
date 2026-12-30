//! 规划仅修改内存候选。授权的单位是模块、方向和服务，不是点对点绑定。
use super::*;
use crate::identity::ServiceId;
use std::fmt;

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum Direction {
    Provide,
    Consume,
}
use Direction::*;

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Grant(ModuleId, Direction, ServiceId);

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.1 {
            Provide => "provide",
            Consume => "consume",
        };
        write!(f, "{} {kind} {}", self.0, self.2)
    }
}

impl Grant {
    pub fn parse(id: &str, direction: &str, service: &str) -> io::Result<Self> {
        let kind = match direction {
            "provide" => Provide,
            "consume" => Consume,
            _ => return Err(invalid("--grant expects provide or consume")),
        };
        Ok(Self(
            id.parse().map_err(|_| invalid("invalid --grant module"))?,
            kind,
            service
                .parse()
                .map_err(|_| invalid("invalid --grant service"))?,
        ))
    }

    fn allowed(&self, catalog: &Catalog) -> bool {
        let Some(entry) = catalog.get(&self.0) else {
            return false;
        };
        match self.1 {
            Provide => entry.grants.provide.contains(&self.2),
            Consume => entry.grants.consume.contains(&self.2),
        }
    }
}

type Permissions = BTreeSet<Grant>;

pub(super) fn apply(
    state: &mut StateFile,
    catalog: &mut Catalog,
    grants: &Permissions,
) -> io::Result<()> {
    // Grant 先按模块排序。每个模块只查找和校验一次策略。
    let sorted: Vec<_> = grants.iter().collect();
    for group in sorted.chunk_by(|a, b| a.0 == b.0) {
        let id = &group[0].0;
        let policy = state
            .active
            .values_mut()
            .find_map(|p| p.modules.get_mut(id.as_str()))
            .ok_or(invalid("missing policy"))?;
        for Grant(_, kind, service) in group {
            let set = match kind {
                Provide => &mut policy.provide,
                Consume => &mut policy.consume,
            };
            set.insert(service.to_string());
        }
        let entry = catalog.get_mut(id).ok_or(invalid("module unavailable"))?;
        entry.grants = policy.grants(&entry.module)?;
    }
    Ok(())
}

// 只以本包新增或变化的声明为起点。不能用“旧目录中不存在”推断模块是新装的：
// 隔离包的旧模块也不存在于目录中，无法比较契约，不得据此展开批量许可。
fn changes(
    old: &Catalog,
    new: &Catalog,
    pkg: &Installed,
    added: &BTreeSet<ModuleId>,
) -> Permissions {
    let mut changed = Permissions::new();
    for (id, entry) in new {
        if !pkg.modules.contains_key(id.as_str()) {
            continue;
        }
        let prior = old.get(id).map(|e| &e.module);
        if prior.is_none() && !added.contains(id) {
            continue;
        }
        for (service, versions) in &entry.module.provides {
            if prior.and_then(|m| m.provides.get(service)) != Some(versions) {
                changed.insert(Grant(id.clone(), Provide, service.clone()));
            }
        }
        for r in &entry.module.requires {
            if !prior.is_some_and(|m| m.requires.contains(r)) {
                changed.insert(Grant(id.clone(), Consume, r.service.clone()));
            }
        }
    }
    changed
}

fn compatible<'a>(
    catalog: &'a Catalog,
    consumer: &'a ModuleId,
    req: &'a crate::manifest::ServiceRequirement,
) -> impl Iterator<Item = Grant> + 'a {
    catalog
        .iter()
        .filter(move |(id, e)| {
            *id != consumer
                && e.module
                    .provides
                    .get(&req.service)
                    .and_then(|v| v.matching(&req.version))
                    .is_some()
        })
        .map(|(id, _)| Grant(id.clone(), Provide, req.service.clone()))
}

/// 固定在补授权之前计算：批准的对端不能再作为起点把权限扩散到无关声明。
pub(super) struct Scope {
    changed: Permissions,
    retained: Permissions,
    pairs: Permissions,
}

impl Scope {
    pub fn new(
        old: &Catalog,
        catalog: &Catalog,
        pkg: &Installed,
        added: &BTreeSet<ModuleId>,
    ) -> Self {
        let changed = changes(old, catalog, pkg, added);
        let retained = changed
            .iter()
            .filter(|g| g.allowed(catalog))
            .cloned()
            .collect();
        let mut pairs = Permissions::new();
        if !changed.is_empty() {
            for (id, entry) in catalog {
                for r in &entry.module.requires {
                    let consumer = Grant(id.clone(), Consume, r.service.clone());
                    for provider in compatible(catalog, id, r) {
                        if changed.contains(&consumer) || changed.contains(&provider) {
                            pairs.insert(consumer.clone());
                            pairs.insert(provider);
                        }
                    }
                }
            }
        }
        Self {
            changed,
            retained,
            pairs,
        }
    }

    fn contains(&self, g: &Grant) -> bool {
        self.changed.contains(g) || self.pairs.contains(g)
    }

    pub fn can_provide(&self, id: &ModuleId, service: &ServiceId) -> bool {
        self.contains(&Grant(id.clone(), Provide, service.clone()))
    }

    pub fn can_consume(&self, id: &ModuleId, service: &ServiceId) -> bool {
        self.contains(&Grant(id.clone(), Consume, service.clone()))
    }

    // 批量只授权能匹配的双方；精确授权也可指定本次变化但尚无对端的声明。
    pub fn requested<'a>(
        &'a self,
        all: bool,
        explicit: &'a Permissions,
    ) -> io::Result<&'a Permissions> {
        if all {
            return Ok(&self.pairs);
        }
        if let Some(g) = explicit.iter().find(|g| !self.contains(g)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "--grant {g}: not a changed declaration or its compatible peer; use a separate grant for existing declarations"
                ),
            ));
        }
        Ok(explicit)
    }
}

pub(super) struct Question {
    choices: Vec<Permissions>,
}

impl Question {
    pub fn prompt(&self) -> &'static str {
        if self.choices.len() == 1 {
            "Include these permissions in the upgrade? [y/N] "
        } else {
            "Choose a permission plan by number (Enter cancels): "
        }
    }

    pub fn select(self, line: &str) -> io::Result<Permissions> {
        if self.choices.len() == 1 {
            install::approved(line)?;
            return Ok(self.choices.into_iter().next().unwrap());
        }
        line.strip_suffix('\n')
            .and_then(|s| s.trim().parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| self.choices.into_iter().nth(i))
            .ok_or(invalid(
                "invalid selection or cancelled; deployment unchanged",
            ))
    }
}

/// 一次只为一项必要依赖提问。合并相同的许可方案，不暗示可对单条连接授权。
/// 每次应答后重算可行集合，先解决能够启动的底层提供者，不提出循环或停用目标。
pub(super) fn question(
    new: &Catalog,
    waiting: &diagnostics::Waiting,
    conflicts: &BTreeSet<ModuleId>,
    scope: &Scope,
) -> Option<Question> {
    for id in conflicts {
        let needs = &waiting[id];
        for r in &new[id].module.requires {
            if !needs.contains_key(&r.service) {
                continue;
            }
            let consumer = Grant(id.clone(), Consume, r.service.clone());
            let mut choices = BTreeMap::<Permissions, Vec<ModuleId>>::new();
            for provider in compatible(new, id, r) {
                if !new[&provider.0].enabled
                    || waiting.contains_key(&provider.0)
                    || !(scope.changed.contains(&consumer) || scope.changed.contains(&provider))
                {
                    continue;
                }
                let missing: Permissions = [consumer.clone(), provider.clone()]
                    .into_iter()
                    .filter(|g| !g.allowed(new))
                    .collect();
                if !missing.is_empty() {
                    choices.entry(missing).or_default().push(provider.0);
                }
            }
            if choices.is_empty() {
                continue;
            }
            println!(
                "Required permissions: {id} requires {} {}",
                r.service, r.version
            );
            for (index, (grants, peers)) in choices.iter().enumerate() {
                println!(
                    "  {}. compatible provider(s): {}",
                    index + 1,
                    peers
                        .iter()
                        .map(ModuleId::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                for grant in grants {
                    println!("     grant {grant}");
                }
            }
            println!(
                "Permissions apply to all compatible peers. Review the resulting connections before final approval."
            );
            return Some(Question {
                choices: choices.into_keys().collect(),
            });
        }
    }
    None
}

fn services(entry: Option<&Entry>) -> BTreeMap<(&'static str, &ServiceId), String> {
    let mut result = BTreeMap::new();
    if let Some(e) = entry {
        for (id, versions) in &e.module.provides {
            result.insert(("provide", id), versions.to_string());
        }
        for r in &e.module.requires {
            let kind = if r.optional { "optional" } else { "required" };
            result.insert(("consume", &r.service), format!("{} {kind}", r.version));
        }
    }
    result
}

fn show_module(id: &ModuleId, before: Option<&Entry>, after: Option<&Entry>) {
    let version =
        |e: Option<&Entry>| e.map_or_else(|| "-".to_string(), |e| e.module.version.to_string());
    println!(
        "  {id}  {} -> {}  enabled={}",
        version(before),
        version(after),
        after.is_some_and(|e| e.enabled)
    );
    if let Some(next) = after {
        println!(
            "    pipe={} allow_additional_requires={}",
            next.module.pipe, next.module.allow_additional_requires
        );
    }
    let old = services(before);
    let new = services(after);
    for key @ (kind, service) in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        match (old.get(key), new.get(key)) {
            (Some(a), Some(b)) if a != b => println!("    ~ {kind} {service}  {a} -> {b}"),
            (Some(a), None) => println!("    - {kind} {service}  {a}"),
            (Some(_), Some(b)) => println!("      {kind} {service}  {b}"),
            (None, Some(b)) => println!("    + {kind} {service}  {b}"),
            _ => unreachable!(),
        }
    }
}

fn permissions(
    id: &ModuleId,
    kind: &str,
    before: &BTreeSet<ServiceId>,
    after: &BTreeSet<ServiceId>,
) {
    for service in before.difference(after) {
        println!("  revoke {id} {kind} {service}");
    }
    for service in after.difference(before) {
        println!("  grant {id} {kind} {service}");
    }
}

// 即使两端许可都没变，次版本变化也可能让原本不兼容的两端匹配。
fn connections(old: &Catalog, new: &Catalog) {
    for (id, entry) in new {
        for r in &entry.module.requires {
            if !entry.grants.consume.contains(&r.service) {
                continue;
            }
            let prior = old
                .get(id)
                .filter(|e| e.grants.consume.contains(&r.service))
                .and_then(|e| e.module.requires.iter().find(|v| v.service == r.service));
            for provider in compatible(new, id, r).filter(|g| g.allowed(new)) {
                let peer = &provider.0;
                let was_matched = prior.is_some_and(|req| {
                    req.version.major == r.version.major
                        && provider.allowed(old)
                        && old[peer]
                            .module
                            .provides
                            .get(&r.service)
                            .and_then(|v| v.matching(&req.version))
                            .is_some()
                });
                if !was_matched {
                    let dormant = if !entry.enabled || !new[peer].enabled {
                        " [disabled]"
                    } else {
                        ""
                    };
                    println!(
                        "  additional match: {id} -> {peer} ({}){dormant}",
                        r.service
                    );
                }
            }
        }
    }
}

pub(super) fn show(state: &StateFile, id: &str, old: &Catalog, new: &Catalog, scope: &Scope) {
    let pkg = &state.active[id];
    println!("Package     {id}");
    if let Some(up) = &state.pending {
        println!("Installed   {}", up.previous.version);
    }
    println!("Candidate   {}", pkg.version);
    if let Some(source) = &pkg.git {
        source.describe();
    }
    if let Some(dir) = &pkg.directory {
        println!("directory={dir:?}");
    }
    println!("fingerprint={}", pkg.fingerprint.label());
    println!("Modules and services:");
    let empty = Grants::default();
    let mut header = false;
    let ids = old.keys().chain(new.keys()).collect::<BTreeSet<_>>();
    for module in &ids {
        if pkg.modules.contains_key(module.as_str())
            || state
                .pending
                .as_ref()
                .is_some_and(|up| up.previous.modules.contains_key(module.as_str()))
        {
            show_module(module, old.get(module), new.get(module));
        }
    }
    for module in ids {
        let before = old.get(module).map_or(&empty, |e| &e.grants);
        let after = new.get(module).map_or(&empty, |e| &e.grants);
        if before != after {
            if !header {
                println!("Permission changes:");
                header = true;
            }
            permissions(module, "provide", &before.provide, &after.provide);
            permissions(module, "consume", &before.consume, &after.consume);
        }
    }
    for g in scope
        .changed
        .iter()
        .filter(|g| g.allowed(old) && g.allowed(new))
    {
        let action = if scope.retained.contains(g) {
            "retain"
        } else {
            "reauthorize"
        };
        println!("  {action} {g}");
    }
    if header || !scope.changed.is_empty() {
        println!(
            "Grants apply to services, including other compatible peers, not individual connections."
        );
        connections(old, new);
    }
}
