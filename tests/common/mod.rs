use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use tenon_host::manifest::PackageManifest;

pub fn worker(p: &Path, script: &str) -> PackageManifest {
    let path = p.join("worker");
    fs::write(&path,format!("#!/usr/bin/python3\nimport os,sys,json,time\ndef send(**v): print(json.dumps(dict(jsonrpc='2.0',**v)),flush=True)\ninit=json.loads(input())\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    include_str!("../fixtures/minimal/package.toml")
        .parse()
        .unwrap()
}
