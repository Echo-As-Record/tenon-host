use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use tenon_host::{deployment::Root, manifest::PackageManifest, rpc::Peer};

#[test]
fn exclusive_and_scoped() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    fs::copy("/bin/true", p.join("worker")).unwrap();
    let pkg: PackageManifest = include_str!("fixtures/minimal/package.toml")
        .parse()
        .unwrap();
    let m = &pkg.modules()[0];
    let file = p.join("config/demo.minimal.worker.toml");
    let old;
    {
        let root = Root::open(p).unwrap();
        assert!(Root::open(p.join(".")).is_err());
        fs::write(p.join("config/other.toml"), "private = true").unwrap();
        fs::write(&file, "answer = 42").unwrap();
        assert!(root.prepare(m, p).is_err());
        root.initialize_data(m).unwrap();
        let launch = root.prepare(m, p).unwrap();
        fs::write(&file, "answer = 7").unwrap();
        assert_eq!(launch.context()["config"], serde_json::json!({"answer":42}));
        let resources = &launch.context()["resources"];
        assert_eq!(resources.as_object().unwrap().len(), 4);
        old = resources["runtime"].as_str().unwrap().to_owned();
        fs::write(
            Path::new(resources["data"].as_str().unwrap()).join("saved"),
            "kept",
        )
        .unwrap();
    }
    assert!(!Path::new(&old).exists());
    let root = Root::open(p).unwrap();
    let launch = root.prepare(m, p).unwrap();
    assert_ne!(launch.context()["resources"]["runtime"], old);
    assert_eq!(launch.context()["config"]["answer"], 7);
    assert_eq!(
        fs::read_to_string(p.join("data/demo.minimal.worker/saved")).unwrap(),
        "kept"
    );
    for v in [
        "n = nan",
        "d = 2020-01-01",
        "n = 9007199254740992",
        "private = ",
    ] {
        fs::write(&file, v).unwrap();
        assert!(root.prepare(m, p).is_err());
    }
    fs::remove_file(&file).unwrap();
    symlink(p.join("config/other.toml"), &file).unwrap();
    assert!(root.prepare(m, p).is_err());
}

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
