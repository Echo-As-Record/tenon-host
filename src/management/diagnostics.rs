//! 离线与升级使用静态可行集合。在线只解释实际 Waiting 的模块，不能把
//! 静态可行但尚未 Ready 的提供者当成可用，也不能把可选需求当成故障。
use super::*;
use crate::{
    identity::ServiceId,
    lifecycle::{Shutdown, State},
};
use std::fmt::Write;

pub(super) type Waiting = BTreeMap<ModuleId, BTreeMap<ServiceId, Vec<ModuleId>>>;

pub(super) fn verbose(options: &[&str]) -> io::Result<bool> {
    match options {
        [] => Ok(false),
        ["--verbose"] => Ok(true),
        _ => Err(invalid("usage: status [--verbose]")),
    }
}

fn live_waiting(host: &Host) -> Waiting {
    let mut waiting = Waiting::new();
    for (id, entry) in host.catalog() {
        if host.state(id) != State::Waiting {
            continue;
        }
        for req in entry.module.requires.iter().filter(|r| !r.optional) {
            let candidates: Vec<_> = host
                .catalog()
                .iter()
                .filter(|(_, other)| entry.eligible(req, other).is_some())
                .map(|(id, _)| id.clone())
                .collect();
            if !candidates.iter().any(|id| host.state(id) == State::Ready) {
                waiting
                    .entry(id.clone())
                    .or_default()
                    .insert(req.service.clone(), candidates);
            }
        }
    }
    waiting
}

// 只有当前缺失的必要服务及其合格候选能形成等待环。遍历而不递归，
// 也不把仅仅依赖某个环的下游模块误报为环的一部分。
fn closes_cycle(waiting: &Waiting, consumer: &ModuleId, provider: &ModuleId) -> bool {
    let mut stack = vec![provider];
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if id == consumer {
            return true;
        }
        if seen.insert(id)
            && let Some(needs) = waiting.get(id)
        {
            stack.extend(needs.values().flatten());
        }
    }
    false
}

#[derive(Clone, Copy)]
enum View<'a> {
    Offline,
    ConsolePlan,
    Online(&'a Host),
    Upgrade(&'a Catalog, &'a plan::Scope),
}

impl View<'_> {
    fn grant(self, eligible: impl FnOnce(&plan::Scope) -> bool) -> &'static str {
        match self {
            Self::Offline => "tenon grant",
            Self::Upgrade(_, scope) if eligible(scope) => "retry upgrade with --grant",
            _ => "grant",
        }
    }
}

fn explain(catalog: &Catalog, waiting: &Waiting, id: &ModuleId, view: View<'_>) -> String {
    let Some(needs) = waiting.get(id) else {
        return String::new();
    };
    let entry = &catalog[id];
    let mut text = String::new();
    for req in &entry.module.requires {
        let service = &req.service;
        let Some(candidates) = needs.get(service) else {
            continue;
        };
        writeln!(
            text,
            "  {id} waiting for required service {service} {}",
            req.version
        )
        .unwrap();
        if !entry.grants.consume.contains(service) {
            let grant = view.grant(|scope| scope.can_consume(id, service));
            writeln!(
                text,
                "    Missing consume grant; review: {grant} {id} consume {service}"
            )
            .unwrap();
        }
        let mut found = false;
        for (peer, provider) in catalog {
            let Some(versions) = provider.module.provides.get(service) else {
                continue;
            };
            found = true;
            write!(text, "    Provider {peer} offers {versions}").unwrap();
            if versions.matching(&req.version).is_none() {
                writeln!(
                    text,
                    ": version mismatch; install or upgrade a provider with major {} and minor >= {}.",
                    req.version.major, req.version.minor
                ).unwrap();
                continue;
            }
            if !provider.enabled {
                match view {
                    View::Upgrade(old, _) if !old.contains_key(peer) => {
                        text.push_str("; disabled in this upgrade: use another enabled provider");
                    }
                    View::Offline => write!(text, "; disabled: tenon enable {peer}").unwrap(),
                    _ => write!(text, "; disabled: enable {peer}").unwrap(),
                }
            }
            if !provider.grants.provide.contains(service) {
                let grant = view.grant(|scope| scope.can_provide(peer, service));
                write!(
                    text,
                    "; missing provide grant; review: {grant} {peer} provide {service}"
                )
                .unwrap();
            }
            if candidates.contains(peer) {
                if closes_cycle(waiting, id, peer) {
                    text.push_str("; required dependency cycle: install an independent provider or change the requirements");
                } else if let View::Online(host) = view {
                    write!(
                        text,
                        "; not ready ({:?}): check status --verbose",
                        host.state(peer)
                    )
                    .unwrap();
                } else {
                    text.push_str("; blocked by required dependencies: check status --verbose");
                }
            }
            text.push('\n');
        }
        if !found {
            writeln!(
                text,
                "    No provider declares {service}; install a compatible provider (help install)."
            )
            .unwrap();
        }
    }
    text
}

pub(super) fn upgrade_error(
    new: &Catalog,
    waiting: &Waiting,
    conflicts: &BTreeSet<ModuleId>,
    old: &Catalog,
    scope: &plan::Scope,
) -> io::Error {
    let mut details = String::new();
    for id in conflicts {
        details.push_str(&explain(new, waiting, id, View::Upgrade(old, scope)));
    }
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Upgrade blocked: required services unavailable.\n{details}No changes applied."),
    )
}

pub(super) fn install_waiting(
    catalog: &Catalog,
    waiting: &Waiting,
    added: &BTreeSet<ModuleId>,
    online: bool,
) {
    let view = if online {
        View::ConsolePlan
    } else {
        View::Offline
    };
    for id in added {
        print!("{}", explain(catalog, waiting, id, view));
    }
}

fn declarations(state: &StateFile, entry: &Entry, verbose: bool) {
    let module = &entry.module;
    let id = &module.id;
    if verbose {
        println!(
            "  protocol={} pipe={} allow_additional_requires={}",
            module.protocol, module.pipe, module.allow_additional_requires
        );
    }
    for (service, versions) in &module.provides {
        let granted = entry.grants.provide.contains(service);
        if granted || verbose {
            println!("{id} provides {service} {versions} granted={granted}");
        }
    }
    state.show_requirements(id, module);
}

pub(super) fn offline(
    state: &StateFile,
    catalog: &Catalog,
    isolated: &BTreeSet<String>,
    verbose: bool,
) {
    for (id, p) in &state.active {
        let status = if isolated.contains(id) {
            "quarantined"
        } else {
            "verified"
        };
        println!(
            "{id} {} integrity={status} fingerprint={}",
            p.version,
            p.fingerprint.label()
        );
        if let Some(source) = &p.git {
            source.describe();
        } else if let Some(path) = &p.directory {
            println!("directory={path:?}");
        }
    }
    if let Some(u) = &state.pending {
        println!("verifying {} from {}", u.package, u.previous.version);
    }
    let waiting = blocked(catalog);
    for (id, entry) in catalog {
        print!(
            "{id} enabled={} version={}",
            entry.enabled, entry.module.version
        );
        if !verbose {
            print!(
                " allow_additional_requires={}",
                entry.module.allow_additional_requires
            );
        }
        println!();
        declarations(state, entry, verbose);
        print!("{}", explain(catalog, &waiting, id, View::Offline));
    }
}

pub(super) fn online(state: &StateFile, host: &Host, verbose: bool) {
    if let Some(up) = &state.pending {
        println!(
            "{} pending verification; stop and recover if verification fails",
            up.package
        );
    }
    let catalog = host.catalog();
    let waiting = live_waiting(host);
    for (pkg, installed) in &state.active {
        if installed.modules.keys().any(|name| {
            name.parse::<ModuleId>()
                .is_ok_and(|id| !catalog.contains_key(&id))
        }) {
            println!("{pkg} quarantined version={}", installed.version);
        }
    }
    for (id, entry) in catalog {
        let status = host.state(id);
        print!("{id} {status:?} version={}", entry.module.version);
        if let Some((pkg, _)) = id.as_str().rsplit_once('.') {
            print!(" package={}", state.active[pkg].version);
        }
        if verbose {
            print!(" enabled={}", entry.enabled);
        }
        if let Some(fault) = host.fault(id) {
            print!(" fault={fault:?}");
        }
        if let Some(shutdown) = host.last_shutdown(id)
            && (verbose || shutdown != Shutdown::Graceful)
        {
            print!(" shutdown={shutdown:?}");
        }
        if host.paused(id) {
            print!(" (paused)");
        } else if status == State::Waiting && !waiting.contains_key(id) {
            print!(" (startup pending)");
        }
        println!();
        print!("{}", explain(catalog, &waiting, id, View::Online(host)));
        if verbose {
            declarations(state, entry, true);
        }
    }
}
