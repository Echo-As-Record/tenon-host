//! 两个独立的 Python SDK 进程与实际 Host 通信，不借用测试夹具的协议循环。
mod common;
use common::worker;
#[path = "common/cluster.rs"]
mod cluster;
use cluster::*;
use std::{fs, time::Duration};
use tenon_host::lifecycle::{Shutdown, State};

#[tokio::test]
async fn python_sdk_round_trip_and_graceful_stop() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut producer = entry("producer", "math", "");
    producer.module.name = Some("计算器".into());
    producer.module.description = Some("双倍".into());
    let mut h = host(
        root,
        vec![(producer, ""), (entry("client", "", "math"), "")],
    );
    h.grace = Duration::from_secs(2);
    for name in ["producer", "client"] {
        let dir = root.join(id(name).as_str());
        fs::write(
            dir.join("tenon_sdk.py"),
            include_bytes!("../sdk/python/tenon_sdk/__init__.py"),
        )
        .unwrap();
        // 首次 tick 前替换完整入口。worker 辅助函数已授予可执行权限。
        fs::write(dir.join("worker"), include_bytes!("fixtures/sdk_module.py")).unwrap();
    }
    until(&mut h, |h| {
        h.state(&id("client")) == State::Ready && root.join("demo.minimal.client/verified").exists()
    })
    .await;
    h.shutdown().await;
    for name in ["client", "producer"] {
        assert_eq!(h.last_shutdown(&id(name)), Some(Shutdown::Graceful));
        assert!(root.join(id(name).as_str()).join("closed").exists());
    }
}
