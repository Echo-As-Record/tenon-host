mod common;
use common::worker;
#[path = "common/cluster.rs"]
mod cluster;
use cluster::*;
use std::{fs, process::Command};
use tenon_host::lifecycle::{Shutdown, State};

#[tokio::test]
async fn empty_host_ticks_then_stops() {
    let t = tempfile::tempdir().unwrap();
    let mut h = host(t.path(), vec![]);
    for _ in 0..3 {
        h.tick().await;
    }
    assert!(h.catalog().is_empty());
    h.shutdown().await;
}

const PROVIDER: &str = r#"
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
pending=[]
for line in sys.stdin:
    v=json.loads(line)
    if v.get('method')=='tenon.shutdown':
        send(id=v['id'],result={})
        break
    if v.get('method')!='tenon.invoke': continue
    pending.append(v)
    if len(pending)==8:
        for r in reversed(pending):
            send(id=r['id'], result=r['params']['arguments']['n']*2)
        pending.clear()
"#;

const CLIENT: &str = r#"
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
assert 'result' in json.loads(input())
binding=init['params']['dependencies'][0]['bindings'][0]['id']
def batch(start, marker):
    for i in range(start,start+8):
        send(id=i,method='tenon.call',params=dict(binding=binding,method='double',arguments=dict(n=i),timeout_ms=3000))
    for i in reversed(range(start,start+8)):
        reply=json.loads(input())
        assert reply['id']==i and reply['result']==2*i
    open(marker,'w').close()

role=init['params']['module']['id'].split('.')[-1]
if role=='client':
    batch(2,'passed')
elif role=='good':
    for start,phase in [(2,'during'),(10,'after')]:
        while not os.path.exists(phase): time.sleep(.005)
        batch(start,phase+'.passed')
else:
    send(id=2,method='tenon.call',params=dict(binding=binding,method='hang',arguments={},timeout_ms=10000))
for line in sys.stdin:
    v=json.loads(line)
    if v.get('method')=='tenon.shutdown':
        send(id=v['id'],result={})
        break
"#;
#[tokio::test]
async fn replace_provider_without_restarting_host_or_editing_client() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    let mut h = host(
        p,
        vec![
            (entry("server", "x", ""), PROVIDER),
            (entry("client", "", "x"), CLIENT),
        ],
    );
    let marker = p.join("demo.minimal.client/passed");
    until(&mut h, |_| marker.exists()).await;
    let old = h.instance(&id("client")).unwrap().to_owned();
    h.set_enabled(&id("server"), false, true).unwrap();
    until(&mut h, |h| {
        h.state(&id("server")) == State::Stopped && h.state(&id("client")) == State::Waiting
    })
    .await;
    for name in ["server", "client"] {
        assert_eq!(h.last_shutdown(&id(name)), Some(Shutdown::Graceful));
    }
    fs::remove_file(&marker).unwrap();
    // 仅替换已停止的测试夹具，不改动实际安装目录。
    let node = Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .expect("Node.js required");
    assert!(node.status.success());
    let exe = String::from_utf8(node.stdout).unwrap();
    fs::write(
        p.join("demo.minimal.server/worker"),
        format!("#!{}\n{}", exe.trim(), include_str!("fixtures/double.cjs")),
    )
    .unwrap();
    h.set_enabled(&id("server"), true, false).unwrap();
    until(&mut h, |_| marker.exists()).await;
    assert_ne!(h.instance(&id("client")), Some(old.as_str()));
    h.shutdown().await;
}

#[tokio::test]
async fn hung_then_crashed_provider_does_not_block_other_pair() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    let slow = r#"
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
for line in sys.stdin:
    if json.loads(line).get('method')=='tenon.invoke':
        open('blocked','w').close()
        while not os.path.exists('crash'): time.sleep(.005)
        os._exit(9)
"#;
    let mut h = host(
        p,
        vec![
            (entry("bad", "slow", ""), slow),
            (entry("waiter", "", "slow"), CLIENT),
            (entry("fast", "x", ""), PROVIDER),
            (entry("good", "", "x"), CLIENT),
        ],
    );
    let bad = p.join("demo.minimal.bad");
    let client = p.join("demo.minimal.good");
    until(&mut h, |h| {
        bad.join("blocked").exists() && h.state(&id("good")) == State::Ready
    })
    .await;
    let before = h.instance(&id("good")).unwrap().to_owned();
    fs::write(client.join("during"), "").unwrap();
    until(&mut h, |_| client.join("during.passed").exists()).await;
    assert_eq!(h.state(&id("bad")), State::Ready);
    fs::write(bad.join("crash"), "").unwrap();
    until(&mut h, |h| h.fault(&id("bad")).is_some()).await;
    fs::write(client.join("after"), "").unwrap();
    until(&mut h, |_| client.join("after.passed").exists()).await;
    assert_eq!(h.instance(&id("good")), Some(before.as_str()));
    h.shutdown().await;
}
