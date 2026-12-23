use std::{path::Path, time::Duration};
use tenon_host::{
    deployment::Root,
    discovery::{Catalog, Entry, Grants},
    host::Host,
    identity::ModuleId,
    manifest::{PackageManifest, ServiceRequirement},
};
pub fn id(name: &str) -> ModuleId {
    format!("demo.minimal.{name}").parse().unwrap()
}
pub fn entry(name: &str, offer: &str, need: &str) -> Entry {
    let pkg: PackageManifest = include_str!("../fixtures/minimal/package.toml")
        .parse()
        .unwrap();
    let mut module = pkg.modules()[0].clone();
    module.id = id(name);
    let mut grants = Grants::default();
    if !offer.is_empty() {
        let s = format!("demo.{offer}").parse().unwrap();
        module.provides.insert(
            s,
            tenon_host::version::OfferedVersions::new(["1.2".parse().unwrap()]).unwrap(),
        );
        grants.provide = module.provides.keys().cloned().collect();
    }
    if !need.is_empty() {
        module.requires.push(ServiceRequirement {
            service: format!("demo.{need}").parse().unwrap(),
            version: "1.1".parse().unwrap(),
            optional: false,
        });
        grants.consume.insert(module.requires[0].service.clone());
    }
    Entry {
        module,
        enabled: true,
        grants,
    }
}
pub fn host(p: &Path, entries: Vec<(Entry, &str)>) -> Host {
    let mut catalog = Catalog::new();
    let mut paths = std::collections::BTreeMap::new();
    let root = Root::open(p).unwrap();
    for (e, script) in entries {
        root.initialize_data(&e.module).unwrap();
        let dir = p.join(e.module.id.as_str());
        std::fs::create_dir(&dir).unwrap();
        super::worker(&dir, script);
        paths.insert(e.module.id.clone(), dir);
        catalog.insert(e.module.id.clone(), e);
    }
    let mut h = Host::new(root, catalog, paths).unwrap();
    h.grace = Duration::from_millis(300);
    h
}
pub async fn until(h: &mut Host, check: impl Fn(&Host) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !check(h) {
            h.tick().await;
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
    })
    .await
    .unwrap();
}
