mod common;
use common::worker;
#[path = "common/cluster.rs"]
mod cluster;
use cluster::*;
use tenon_host::{discovery::*, lifecycle::State};
#[test]
fn alternatives_break_cycle() {
    let mut all = Catalog::from([
        (id("a"), entry("a", "y", "x")),
        (id("b"), entry("b", "x", "y")),
    ]);
    assert_eq!(blocked(&all).len(), 2);
    all.insert(id("c"), entry("c", "x", ""));
    assert!(blocked(&all).is_empty());
}
#[test]
fn full_snapshots_or_disconnect() {
    let mut c = entry("c", "", "x");
    c.module.requires[0].optional = true;
    let mut view = View::new("r0123456789abcdef0123456789abcdef");
    let mut ready = Ready::new();
    let mut all = Catalog::new();
    view.refresh(&c, &all, &ready).unwrap();
    assert_eq!(
        view.query("demo.x").unwrap()["bindings"],
        serde_json::json!([])
    );
    let p = entry("p", "x", "");
    for i in 0..12000 {
        let k = id(&format!("provider{i}"));
        let mut provider = p.clone();
        provider.module.id = k.clone();
        ready.insert(k.clone(), format!("r{i}"));
        all.insert(k, provider);
        if i == 0 {
            assert_eq!(
                view.refresh(&c, &all, &ready).unwrap()[0]["params"]["revision"],
                2
            );
        }
    }
    assert!(view.refresh(&c, &all, &ready).is_err());
    assert!(view.query("demo.x").is_none());
}
const READY: &str = r#"
send(id=1,result={})
send(id=1,method="tenon.ready",params={})
for line in sys.stdin:
 if json.loads(line).get("method")=="tenon.shutdown": break
"#;
#[tokio::test]
async fn loss_before_and_after_ready() {
    for stage in [State::Starting, State::Ready] {
        let t = tempfile::tempdir().unwrap();
        let delayed = format!("time.sleep(0.1)\n{READY}");
        let mut h = host(
            t.path(),
            vec![
                (entry("p", "x", ""), READY),
                (entry("c", "", "x"), &delayed),
            ],
        );
        let c = id("c");
        let p = id("p");
        until(&mut h, |h| h.state(&c) == stage).await;
        let old = h.instance(&c).unwrap().to_string();
        assert!(h.set_enabled(&p, false, false).is_err());
        let grants = h.catalog()[&p].grants.clone();
        h.authorize(&p, Grants::default()).unwrap();
        assert_eq!(h.state(&c), State::Stopping);
        h.authorize(&p, grants).unwrap();
        until(&mut h, |h| h.state(&c) == State::Ready).await;
        assert_ne!(h.instance(&c), Some(old.as_str()));
        assert!(h.fault(&c).is_none());
        h.shutdown().await;
    }
}

#[tokio::test]
async fn cascade_keeps_consumer_enabled_and_stops_it_first() {
    let t = tempfile::tempdir().unwrap();
    let p = id("a");
    let c = id("z");
    let provider = format!(
        "{READY}\nif os.path.exists('../demo.minimal.z/closed'):open('ordered','w').close()"
    );
    let consumer = format!("{READY}\ntime.sleep(.03)\nopen('closed','w').close()");
    let mut h = host(
        t.path(),
        vec![
            (entry("a", "x", ""), &provider),
            (entry("z", "", "x"), &consumer),
        ],
    );
    until(&mut h, |h| h.state(&c) == State::Ready).await;
    h.set_enabled(&p, false, true).unwrap();
    until(&mut h, |h| {
        h.state(&p) == State::Stopped && h.state(&c) == State::Waiting
    })
    .await;
    assert!(t.path().join("demo.minimal.a/ordered").exists());
    assert!(h.catalog()[&c].enabled);
    h.shutdown().await;
}

#[tokio::test]
async fn cascade_orders_same_wave_consumers_in_both_id_orders() {
    for (leaf, middle) in [("a", "z"), ("z", "a")] {
        let temp = tempfile::tempdir().unwrap();
        let mut a = entry(leaf, "", "x");
        let y = entry(leaf, "", "y");
        a.module.requires.extend(y.module.requires);
        a.grants.consume.extend(y.grants.consume);
        let script = format!(
            "{READY}\nwith open('../order','a') as f: f.write(init['params']['module']['id'][-1])"
        );
        let slow = format!(
            "{READY}\ntime.sleep(.03)\nwith open('../order','a') as f: f.write(init['params']['module']['id'][-1])"
        );
        let mut h = host(
            temp.path(),
            vec![
                (a, &slow),
                (entry(middle, "y", "x"), &script),
                (entry("p", "x", ""), &script),
            ],
        );
        until(&mut h, |h| h.state(&id(leaf)) == State::Ready).await;
        h.set_enabled(&id("p"), false, true).unwrap();
        until(&mut h, |h| h.state(&id("p")) == State::Stopped).await;
        assert_eq!(
            std::fs::read_to_string(temp.path().join("order")).unwrap(),
            format!("{leaf}{middle}p")
        );
        h.shutdown().await;
    }
}

#[test]
fn unauthorized_optional_query_is_not_an_authorized_empty_set() {
    let mut c = entry("consumer", "", "x");
    c.module.requires[0].optional = true;
    let grants = std::mem::take(&mut c.grants);
    let mut v = View::new("consumer");
    let all = Catalog::from([(id("p"), entry("p", "x", ""))]);
    v.refresh(&c, &all, &Ready::new()).unwrap();
    assert!(v.query("demo.x").is_none());
    assert_eq!(v.initial(&c).unwrap()[0]["bindings"], serde_json::json!([]));
    c.grants = grants;
    v.refresh(&c, &all, &Ready::new()).unwrap();
    assert_eq!(
        v.query("demo.x").unwrap()["bindings"],
        serde_json::json!([])
    );
    let ready = Ready::from([(id("p"), "instance".into())]);
    v.refresh(&c, &all, &ready).unwrap();
    let old = v.query("demo.x").unwrap()["bindings"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.grants = Grants::default();
    let changes = v.refresh(&c, &all, &ready).unwrap();
    assert_eq!(changes[0]["params"]["bindings"], serde_json::json!([]));
    assert!(v.query("demo.x").is_none());
    assert!(v.binding("consumer", &old).is_none());
}
