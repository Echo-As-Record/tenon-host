mod common;
use serde_json::json;
use tenon_host::{
    deployment::Root,
    rpc::{self, Peer},
};
use tokio::io::BufReader;

#[tokio::test]
async fn frames() {
    let msg = json!({"jsonrpc":"2.0","id":1,"result":null});
    let bytes = rpc::encode(&msg).unwrap();
    let pair = bytes.repeat(2);
    for capacity in [1, 4096] {
        let mut reader = BufReader::with_capacity(capacity, pair.as_slice());
        for _ in 0..2 {
            assert_eq!(rpc::read(&mut reader).await.unwrap(), msg);
        }
        assert!(rpc::read(&mut reader).await.is_err());
    }
    for mut bad in [
        &bytes[..bytes.len() - 1],
        b"[]\n",
        b"\xff\n",
        &vec![b'a'; rpc::LIMIT],
    ] {
        assert!(rpc::read(&mut bad).await.is_err());
    }
}

#[tokio::test]
async fn independent_directions() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    let pkg = common::worker(
        p,
        r#"
assert 'HOME' not in os.environ and 'PATH' not in os.environ
send(id=1,method='tenon.services',params={})
assert json.loads(input())['result']==42
send(id=1,result={})
"#,
    );
    let root = Root::open(p).unwrap();
    root.initialize_data(&pkg.modules()[0]).unwrap();
    let start = || root.prepare(&pkg.modules()[0], p).unwrap();
    let mut peer = Peer::spawn(start()).unwrap();
    let msg = peer.incoming.recv().await.unwrap().unwrap();
    assert_eq!(msg["method"], "tenon.services");
    peer.send(&json!({"jsonrpc":"2.0","id":1,"result":42}))
        .unwrap();
    assert_eq!(
        peer.incoming.recv().await.unwrap().unwrap()["result"],
        json!({})
    );
    assert!(peer.child.wait().await.unwrap().success());
    std::fs::write(
        p.join("config/demo.minimal.worker.toml"),
        format!("x='{}'", "a".repeat(rpc::LIMIT - 5)),
    )
    .unwrap();
    assert!(Peer::spawn(start()).is_err());
}

#[tokio::test]
async fn limit_includes_lf() {
    let mut value = json!({"jsonrpc":"2.0","id":1,"result":""});
    let length = rpc::LIMIT - rpc::encode(&value).unwrap().len();
    value["result"] = json!("x".repeat(length));
    let mut bytes = rpc::encode(&value).unwrap();
    assert_eq!(bytes.len(), rpc::LIMIT);
    assert_eq!(rpc::read(&mut bytes.as_slice()).await.unwrap(), value);
    bytes.insert(bytes.len() - 1, b' ');
    assert!(rpc::read(&mut bytes.as_slice()).await.is_err());
    value["result"] = json!("x".repeat(length + 1));
    assert!(rpc::encode(&value).is_err());
}

#[tokio::test]
async fn responses_can_reorder_but_request_ids_must_increase() {
    for last in [1, 2] {
        let tmp = tempfile::tempdir().unwrap();
        let root = Root::open(tmp.path()).unwrap();
        let pkg = common::worker(
            tmp.path(),
            &format!(
                "input()\nsend(id=2,result={{}})\nsend(id=1,result={{}})\nsend(id=2,method='tenon.services',params={{}})\nsend(id={last},method='tenon.services',params={{}})"
            ),
        );
        let m = &pkg.modules()[0];
        root.initialize_data(m).unwrap();
        let mut peer = Peer::spawn(root.prepare(m, tmp.path()).unwrap()).unwrap();
        peer.request("tenon.shutdown", json!({})).unwrap();
        for id in [2, 1, 2] {
            assert_eq!(peer.incoming.recv().await.unwrap().unwrap()["id"], id);
        }
        assert_eq!(
            peer.incoming.recv().await.unwrap().unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert!(peer.child.wait().await.unwrap().success());
    }
}

#[tokio::test]
async fn stalled_writer_abandons_stream_without_blocking_other_connections() {
    use std::time::Duration;
    use tokio::time::timeout;
    let tmp = tempfile::tempdir().unwrap();
    let root = Root::open(tmp.path()).unwrap();
    let pkg = common::worker(tmp.path(), "send(id=1,result={})\ntime.sleep(30)");
    let m = &pkg.modules()[0];
    root.initialize_data(m).unwrap();
    let launch = || root.prepare(m, tmp.path()).unwrap();
    let mut blocked = Peer::spawn_with_write_timeout(launch(), Duration::from_millis(200)).unwrap();
    let mut healthy = Peer::spawn(launch()).unwrap();
    let _ = blocked.incoming.recv().await.unwrap().unwrap();
    for _ in 0..3 {
        blocked
            .send(&json!({"jsonrpc":"2.0","id":1,"result":"x".repeat(900000)}))
            .unwrap();
    }
    assert_eq!(healthy.incoming.recv().await.unwrap().unwrap()["id"], 1);
    let err = timeout(Duration::from_secs(3), blocked.incoming.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(
        blocked
            .send(&json!({"jsonrpc":"2.0","id":3,"result":null}))
            .is_err()
    );
    blocked.child.kill().await.unwrap();
    healthy.child.kill().await.unwrap();
}
