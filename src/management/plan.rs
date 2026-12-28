//! 安装计划只产生普通方向许可，不保存通配符，也不改变模块的有效声明。
use super::*;
use crate::identity::ServiceId;

/// 只把与本次新模块匹配的服务展开成许可。停用不影响静态契约匹配。
pub(super) fn grant_all(
    state: &mut StateFile,
    catalog: &mut Catalog,
    added: &BTreeSet<ModuleId>,
) -> io::Result<()> {
    let mut changes = BTreeMap::<ModuleId, Grants>::new();
    for (consumer, entry) in catalog.iter() {
        for req in &entry.module.requires {
            for (provider, other) in catalog.iter() {
                if consumer == provider || !(added.contains(consumer) || added.contains(provider)) {
                    continue;
                }
                if other
                    .module
                    .provides
                    .get(&req.service)
                    .and_then(|v| v.matching(&req.version))
                    .is_some()
                {
                    changes
                        .entry(consumer.clone())
                        .or_default()
                        .consume
                        .insert(req.service.clone());
                    changes
                        .entry(provider.clone())
                        .or_default()
                        .provide
                        .insert(req.service.clone());
                }
            }
        }
    }
    for (id, grants) in changes {
        let policy = state
            .active
            .values_mut()
            .find_map(|p| p.modules.get_mut(id.as_str()))
            .ok_or(invalid("missing policy"))?;
        policy
            .provide
            .extend(grants.provide.iter().map(ToString::to_string));
        policy
            .consume
            .extend(grants.consume.iter().map(ToString::to_string));
        let entry = catalog.get_mut(&id).unwrap();
        entry.grants = policy.grants(&entry.module)?;
    }
    Ok(())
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

// 许可按方向生效，并非点对点；同时列出旧模块之间新开放的候选路径。
fn indirect(old: &Catalog, new: &Catalog) {
    for (id, e) in new {
        let Some(previous) = old.get(id) else {
            continue;
        };
        for r in &e.module.requires {
            if !e.grants.consume.contains(&r.service) {
                continue;
            }
            for (peer, p) in new {
                let Some(prior) = old.get(peer) else { continue };
                if p.grants.provide.contains(&r.service)
                    && !(previous.grants.consume.contains(&r.service)
                        && prior.grants.provide.contains(&r.service))
                    && p.module
                        .provides
                        .get(&r.service)
                        .and_then(|v| v.matching(&r.version))
                        .is_some()
                {
                    println!("  additional match: {id} -> {peer} ({})", r.service);
                }
            }
        }
    }
}

pub(super) fn show(state: &StateFile, id: &str, old: &Catalog, new: &Catalog, grant_all: bool) {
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
    if grant_all {
        println!(
            "Grants apply to services, including other compatible peers, not individual connections."
        );
        indirect(old, new);
    }
}
