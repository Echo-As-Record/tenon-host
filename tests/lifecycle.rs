mod common;
use std::{fs, time::Duration};
use tenon_host::{
    deployment::Root,
    lifecycle::{Instance, Retry, Shutdown, State},
};
use tokio::time::{Instant, sleep, timeout};

const SHORT: Duration = Duration::from_millis(100);
#[tokio::test]
async fn graceful_and_descendants() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    let pkg = common::worker(
        p,
        r#"
if not os.fork(): time.sleep(60);sys.exit()
send(id=1,result={})
send(id=1,method='tenon.ready',params={})
assert 'result' in json.loads(input())
v=json.loads(input())
assert v['method']=='tenon.shutdown'
send(id=v['id'],result={})
open('stopped','w').close()
"#,
    );
    let root = Root::open(p).unwrap();
    root.initialize_data(&pkg.modules()[0]).unwrap();
    let mut i = Instance::start(
        root.prepare(&pkg.modules()[0], p).unwrap(),
        Duration::from_secs(3),
    )
    .unwrap();
    let group = i.peer.child.id().unwrap();
    while i.state() != State::Ready {
        i.poll(true).unwrap();
        sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        i.shutdown("disabled", Duration::from_secs(1))
            .await
            .unwrap(),
        Shutdown::Graceful
    );
    assert!(p.join("stopped").exists());
    assert_eq!(unsafe { libc::kill(-(group as i32), 0) }, -1);
}
#[tokio::test]
async fn timeout_and_exit() {
    for script in [
        "time.sleep(30)",
        "sys.exit(1)",
        "send(id=1,result={});time.sleep(30)",
    ] {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        let pkg = common::worker(p, script);
        let root = Root::open(p).unwrap();
        root.initialize_data(&pkg.modules()[0]).unwrap();
        let mut i = Instance::start(root.prepare(&pkg.modules()[0], p).unwrap(), SHORT).unwrap();
        let pid = i.peer.child.id().unwrap();
        timeout(Duration::from_secs(2), async {
            while i.poll(true).is_ok() {
                assert_eq!(i.state(), State::Starting);
                sleep(Duration::from_millis(5)).await;
            }
            i.shutdown("failed", SHORT).await.unwrap();
        })
        .await
        .unwrap();
        assert!(fs::metadata(format!("/proc/{pid}")).is_err());
    }
}
#[test]
fn bounded_retry() {
    let t = Instant::now();
    let mut r = Retry::default();
    for s in [1, 2, 4, 8, 16] {
        assert_eq!(r.failure(t), Some(t + Duration::from_secs(s)));
    }
    assert!(r.failure(t).is_none());
    assert!(r.failure(t + Duration::from_secs(60)).is_some());
}

#[tokio::test]
async fn shutdown_requires_matching_ack_and_clean_exit() {
    for (script, outcome) in [
        ("pass", Shutdown::Unacknowledged),
        ("send(id=100,result={})", Shutdown::Unacknowledged),
        (
            "send(id=v['id'],result={});sys.exit(3)",
            Shutdown::AbnormalExit,
        ),
        (
            "send(id=v['id'],result={});time.sleep(30)",
            Shutdown::Forced,
        ),
        ("time.sleep(30)", Shutdown::Forced),
    ] {
        let t = tempfile::tempdir().unwrap();
        let root = Root::open(t.path()).unwrap();
        let pkg = common::worker(
            t.path(),
            &format!(
                "send(id=1,result={{}})\nsend(id=1,method='tenon.ready',params={{}})\ninput()\nv=json.loads(input())\n{script}"
            ),
        );
        let m = &pkg.modules()[0];
        root.initialize_data(m).unwrap();
        let mut i =
            Instance::start(root.prepare(m, t.path()).unwrap(), Duration::from_secs(3)).unwrap();
        while i.state() != State::Ready {
            i.poll(true).unwrap();
            sleep(Duration::from_millis(3)).await;
        }
        let pid = i.peer.child.id().unwrap();
        assert_eq!(
            timeout(
                Duration::from_secs(3),
                i.shutdown("test", Duration::from_millis(300))
            )
            .await
            .unwrap()
            .unwrap(),
            outcome
        );
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    }
}
