use super::*;
use crate::{identity::ServiceId, integrity::fingerprint, version::OfferedVersions};
use serde_json::json;
use std::fs;

fn id(name: &str) -> ModuleId {
    format!("demo.minimal.{name}").parse().unwrap()
}

fn host(p: &Path, names: &[&str]) -> Host {
    let root = Root::open(p).unwrap();
    let path = p.join("program");
    fs::create_dir(&path).unwrap();
    let mut entry = worker(&path);
    entry.module.pipe = true;
    let mut catalog = Catalog::new();
    let mut paths = BTreeMap::new();
    for name in names {
        entry.module.id = id(name);
        root.initialize_data(&entry.module).unwrap();
        catalog.insert(id(name), entry.clone());
        paths.insert(id(name), path.clone());
    }
    Host::new(root, catalog, paths).unwrap()
}

fn service(h: &mut Host, name: &str, providers: &[&str], consumers: &[(&str, bool)]) {
    let s: ServiceId = name.parse().unwrap();
    for provider in providers {
        let e = h.catalog.get_mut(&id(provider)).unwrap();
        e.module.provides.insert(
            s.clone(),
            OfferedVersions::new(["1.0".parse().unwrap()]).unwrap(),
        );
        e.grants.provide.insert(s.clone());
    }
    for &(consumer, optional) in consumers {
        let e = h.catalog.get_mut(&id(consumer)).unwrap();
        e.module.requires.push(ServiceRequirement {
            service: s.clone(),
            optional,
            version: "1.0".parse().unwrap(),
        });
        e.grants.consume.insert(s.clone());
    }
}

#[tokio::test]
async fn batch_pause_predicts_only_running_required_consumers_and_resumes_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let mut h = host(tmp.path(), &["p", "q", "middle", "client", "observer"]);
    service(
        &mut h,
        "demo.x",
        &["p", "q"],
        &[("middle", false), ("observer", true)],
    );
    service(&mut h, "demo.y", &["middle"], &[("client", false)]);
    let targets = BTreeSet::from([id("p"), id("q")]);
    let consumers = BTreeSet::from([id("middle"), id("client")]);
    until(&mut h, |h| h.state(&id("client")) == State::Starting).await;
    assert_eq!(h.impact(&targets), consumers);
    ready(&mut h).await;
    assert!(h.impact(&BTreeSet::from([id("p")])).is_empty());
    assert_eq!(h.impact(&targets), consumers);
    let before = h.ready.clone();
    h.pause(&targets);
    assert!(h.waiting_for_consumers(&id("p")));
    assert!(h.waiting_for_consumers(&id("middle")));
    assert!(h.impact(&targets).is_empty());
    let stopping = &targets | &consumers;
    assert!(stopping.iter().all(|id| h.state(id) == State::Stopping));
    until(&mut h, |h| h.drained(&stopping).unwrap()).await;
    h.tick().await;
    assert!(stopping.iter().all(|id| h.state(id) == State::Waiting));
    h.resume(&targets);
    ready(&mut h).await;
    assert!(stopping.iter().all(|id| h.ready[id] != before[id]));
    assert_eq!(h.ready[&id("observer")], before[&id("observer")]);
    h.shutdown().await;
}

#[tokio::test]
async fn publish_replaces_only_drained_slots_and_invalidates_old_routes_and_pipes() {
    let tmp = tempfile::tempdir().unwrap();
    let mut h = host(tmp.path(), &["provider", "client"]);
    service(&mut h, "demo.x", &["provider"], &[("client", true)]);
    let p = id("provider");
    let c = id("client");
    let targets = BTreeSet::from([p.clone(), id("quarantined")]);
    ready(&mut h).await;
    let before = h.ready.clone();
    let snapshot = h.slots[&c]
        .live
        .as_ref()
        .unwrap()
        .view
        .query("demo.x")
        .unwrap();
    let binding = snapshot["bindings"][0]["id"].as_str().unwrap();
    h.pipe_request(
        &c,
        2,
        "tenon.pipe.create",
        &json!({"binding":binding,"direction":"send"}),
    )
    .unwrap();
    assert_eq!(h.pipes.len(), 1);
    let call = json!({"id":3,"method":"tenon.call","params":{"binding":binding,"method":"hold","arguments":{}}});
    h.route(&c, &call, Instant::now()).unwrap();
    let new = h.deployment_root().path().join("candidate");
    fs::create_dir(&new).unwrap();
    worker(&new);
    let mut paths = h.paths.clone();
    paths.insert(p.clone(), new.clone());
    let approval = Approval::parse(&fingerprint(&new).unwrap()).unwrap();
    let approvals = BTreeMap::from([(p.clone(), approval)]);
    // 旧调用可排空，但未领取端点立即失效；强制过排空期限后也不能转给新实例。
    h.grace = Duration::ZERO;
    h.pause(&targets);
    h.grace = Duration::from_secs(1);
    assert_eq!(h.calls.len(), 1);
    assert!(h.pipes.is_empty());
    assert!(!h.drained(&targets).unwrap());
    assert!(
        h.publish(
            &targets,
            h.catalog.clone(),
            paths.clone(),
            approvals.clone()
        )
        .is_err()
    );
    until(&mut h, |h| h.drained(&targets).unwrap()).await;
    assert!(h.calls.is_empty());
    assert!(
        h.publish(&targets, h.catalog.clone(), paths.clone(), BTreeMap::new())
            .is_err()
    );
    h.publish(&targets, h.catalog.clone(), paths, approvals)
        .unwrap();
    h.tick().await;
    assert!(h.slots[&p].checking.is_some());
    h.pause(&targets);
    assert!(h.slots[&p].checking.is_none());
    // 暂停前的核验结果不得复用；修复后重启可以解除普通的启动故障。
    fs::write(new.join("worker"), b"changed").unwrap();
    h.resume(&targets);
    until(&mut h, |h| h.state(&p) == State::Failed).await;
    assert!(h.fault(&p).unwrap().contains("integrity"));
    worker(&new);
    h.pause(&targets);
    h.resume(&targets);
    ready(&mut h).await;
    assert_ne!(h.ready[&p], before[&p]);
    assert!(h.resolve_binding(&c, binding).is_err());
    h.pause(&targets);
    until(&mut h, |h| h.drained(&targets).unwrap()).await;
    let mut catalog = h.catalog.clone();
    let mut paths = h.paths.clone();
    catalog.remove(&p);
    paths.remove(&p);
    h.publish(&targets, catalog, paths, BTreeMap::new())
        .unwrap();
    h.tick().await;
    assert!(!h.slots.contains_key(&p));
    assert_eq!(h.ready[&c], before[&c]);
    h.shutdown().await;
}

#[tokio::test]
async fn failed_reap_survives_retry_reset_and_blocks_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let mut h = host(tmp.path(), &["p"]);
    let p = id("p");
    let targets = BTreeSet::from([p.clone()]);
    let slot = h.slots.get_mut(&p).unwrap();
    slot.last_shutdown = Some(Shutdown::Graceful);
    slot.retiring = Some(tokio::spawn(async { Err(io::Error::other("lost child")) }));
    h.pause(&targets);
    assert!(!h.drained(&targets).unwrap());
    until(&mut h, |h| h.state(&p) == State::Failed).await;
    assert!(
        h.drained(&targets)
            .unwrap_err()
            .to_string()
            .contains("lost child")
    );
    assert_eq!(h.last_shutdown(&p), None);
    h.resume(&targets);
    assert!(h.set_enabled(&p, true, false).is_err());
    h.tick().await;
    assert!(h.drained(&targets).is_err());
    assert!(
        h.publish(&targets, Catalog::new(), BTreeMap::new(), BTreeMap::new())
            .is_err()
    );
    assert_eq!(h.state(&p), State::Failed);
    h.shutdown().await;
}
