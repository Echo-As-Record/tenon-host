// 独立测试进程：避免 fork 到 exec 之间短暂继承另一个测试的部署根文件锁。
use std::{ffi::OsStr, fs, os::unix::fs::PermissionsExt};
use tenon_host::{deployment::Root, manifest::PackageManifest, rpc::Peer};

#[tokio::test]
async fn module_cache_is_available_before_initialize_and_reused_per_module() {
    let temp = tempfile::tempdir().unwrap();
    let deployment = temp.path().join("instance with spaces");
    let worker = temp.path().join("worker");
    fs::write(
        &worker,
        r#"#!/usr/bin/python3
import json, os
from pathlib import Path
cache = os.environ['TENON_MODULE_CACHE']
# 检查 exec 时的原始环境，不计 Python 自行设置的 LC_CTYPE。
assert Path('/proc/self/environ').read_bytes() == b'TENON_MODULE_CACHE=' + os.fsencode(cache) + b'\0'
assert os.path.isabs(cache)
marker = Path(cache) / 'prepared'
reused = marker.exists()
marker.touch()
init = json.loads(input())
assert init['method'] == 'tenon.initialize'
assert init['params']['resources']['cache'] == cache
print(json.dumps({'jsonrpc': '2.0', 'id': init['id'], 'result': {'reused': reused}}))
"#,
    )
    .unwrap();
    fs::set_permissions(worker, fs::Permissions::from_mode(0o700)).unwrap();
    let pkg: PackageManifest = include_str!("fixtures/minimal/package.toml")
        .parse()
        .unwrap();
    let first = &pkg.modules()[0];
    let mut other = first.clone();
    other.id = "demo.minimal.other".parse().unwrap();
    for (module, reused) in [(first, false), (&other, false), (first, true)] {
        let root = Root::open(&deployment).unwrap();
        if !reused {
            root.initialize_data(module).unwrap();
        }
        let launch = root.prepare(module, temp.path()).unwrap();
        let cache = root.path().join("cache").join(module.id.as_str());
        assert_eq!(
            launch.context()["resources"]["cache"],
            cache.to_str().unwrap()
        );
        assert_eq!(
            launch.command().get_envs().collect::<Vec<_>>(),
            [(OsStr::new("TENON_MODULE_CACHE"), Some(cache.as_os_str()))]
        );
        let mut peer = Peer::spawn(launch).unwrap();
        let reply = peer.incoming.recv().await.unwrap().unwrap();
        assert_eq!(reply["result"]["reused"], reused);
        assert!(peer.child.wait().await.unwrap().success());
    }
}
